use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_codec::{Reader, put_addr, put_bytes};
use oleaph_consensus::{FastId, NodeId, Peer};
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_meta::{Assurance, Gateway, Mix, Namespace, NamespaceName, Placement, Registry};
use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
#[cfg(feature = "bft")]
use oleaph_storage::{Abort, Draft, Outcome, Prepare, Primary, Unreadable};
use oleaph_storage::{
    AppName, Command, Deadline, Digest, End, Fuel, Span, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use super::Unresolved;
use super::{Client, ROUTE_TRIES, Time};
#[cfg(feature = "bft")]
use crate::remote::Progress;
use crate::remote::{Call, Reach, Reply, Request};
use crate::shards::untold::Changed;
use crate::shards::{Ended, Shards as _, Witnesses};

pub(super) fn peer(id: u8) -> Peer {
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [id; 32]).verifying_key();
    Peer::new(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000), key)
}

pub(super) fn node(id: u8) -> NodeId {
    NodeId::new(u64::from(id))
}

fn peers(ids: &[u8]) -> BTreeMap<NodeId, Peer> {
    ids.iter().map(|id| (node(*id), peer(*id))).collect()
}

/// Keys before `m`, and from `m` on.
fn halves() -> [Shard; 2] {
    let left = Span::new("", End::Before(b"m".to_vec())).unwrap();
    let right = Span::new("m", End::Unbounded).unwrap();
    [
        Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, left, Epoch::new(1)),
        Shard::new(NamespaceId::DEFAULT, ShardId::new(2), right, Epoch::new(1)),
    ]
}

/// A registry that places each of `shards` on nodes 1, 2 and 3.
fn registry(shards: &[Shard]) -> Registry {
    named(shards, &[], &[])
}

/// A registry that places each of `shards` on nodes 1, 2 and 3, and
/// records `namespaces` besides the default, and the leave `mixes`
/// gives.
fn named(shards: &[Shard], namespaces: &[(NamespaceName, Namespace)], mixes: &[Mix]) -> Registry {
    placed(shards, &[1, 2, 3], namespaces, mixes)
}

/// The Byzantine fault tolerant namespace `ledger`, whose one shard
/// [`ledger`] the committee of `members` keeps.
fn chartered(members: &[u8]) -> Registry {
    let namespace = Namespace::new(ledger().namespace(), Assurance::Bft);
    placed(
        &[ledger()],
        members,
        &[("ledger".parse().unwrap(), namespace)],
        &[],
    )
}

fn ledger() -> Shard {
    Shard::whole(NamespaceId::new(2), ShardId::new(5))
}

/// A registry that places each of `shards` on `nodes`, as [`named`]
/// does.
pub(super) fn placed(
    shards: &[Shard],
    nodes: &[u8],
    namespaces: &[(NamespaceName, Namespace)],
    mixes: &[Mix],
) -> Registry {
    laid(shards, nodes, namespaces, mixes, &[])
}

/// A registry as [`placed`] gives, whose namespaces `fast` take
/// writes on the fast path.
/// Where node 1 serves Redis clients in a registry [`laid`] gives.
const REDIS: ([u8; 4], u16) = ([127, 0, 0, 1], 6379);

fn laid(
    shards: &[Shard],
    nodes: &[u8],
    namespaces: &[(NamespaceName, Namespace)],
    mixes: &[Mix],
    fast: &[NamespaceId],
) -> Registry {
    laid_with(shards, (nodes, namespaces), mixes, fast, None)
}

/// A registry as [`laid`] gives, where the default namespace has the
/// app `installed` names, at its digest, and gives a call that fuel.
fn laid_with(
    shards: &[Shard],
    (nodes, namespaces): (&[u8], &[(NamespaceName, Namespace)]),
    mixes: &[Mix],
    fast: &[NamespaceId],
    installed: Option<(&str, Digest, Fuel)>,
) -> Registry {
    let mut out = 3_u64.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(shards.len()).unwrap().to_le_bytes());
    for shard in shards {
        let replicas: BTreeSet<NodeId> = nodes.iter().copied().map(node).collect();
        let mut placement = Vec::new();
        Placement::new(shard.clone(), replicas, 1)
            .encode(&mut placement)
            .unwrap();
        put_bytes(&mut out, &placement).unwrap();
    }
    out.extend_from_slice(&u32::try_from(namespaces.len()).unwrap().to_le_bytes());
    for (name, namespace) in namespaces {
        put_bytes(&mut out, name.as_str().as_bytes()).unwrap();
        let mut encoded = Vec::new();
        namespace.encode(&mut encoded).unwrap();
        put_bytes(&mut out, &encoded).unwrap();
    }
    out.extend_from_slice(&u32::try_from(mixes.len()).unwrap().to_le_bytes());
    for mix in mixes {
        let (low, high) = mix.namespaces();
        out.extend_from_slice(&low.get().to_le_bytes());
        out.extend_from_slice(&high.get().to_le_bytes());
    }
    out.extend_from_slice(&u32::try_from(fast.len()).unwrap().to_le_bytes());
    for id in fast {
        out.extend_from_slice(&id.get().to_le_bytes());
        out.push(3);
    }
    // No namespace signs its logs.
    out.extend_from_slice(&0_u32.to_le_bytes());
    // No namespace but the default has apps or gives a call other fuel,
    // and none lets only apps write, lets an app call out, is indexed for
    // search, grants an app keys outside its space, or records what an
    // app spent.
    if let Some((app, digest, fuel)) = installed {
        let default = NamespaceId::DEFAULT.get().to_le_bytes();
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        out.extend_from_slice(&1_u32.to_le_bytes());
        put_bytes(&mut out, app.as_bytes()).unwrap();
        digest.encode(&mut out);
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        out.extend_from_slice(&fuel.get().to_le_bytes());
        out.extend_from_slice(&[0; 20]);
    } else {
        out.extend_from_slice(&[0; 32]);
    }
    // Node 1 serves Redis clients.
    out.extend_from_slice(&1_u32.to_le_bytes());
    out.extend_from_slice(&1_u64.to_le_bytes());
    put_addr(&mut out, REDIS.into());
    // No node runs a judge.
    out.extend_from_slice(&0_u32.to_le_bytes());
    Registry::decode(&mut Reader::new(&out)).unwrap()
}

/// What a node does with a request.
#[derive(Debug, Clone)]
enum Node {
    /// It cannot be reached.
    Down,
    /// It gets a request, and its answer is lost.
    Loses,
    /// It does not lead a shard, and names the leader it knows of. It
    /// does tell where the shards are.
    Follows(Option<NodeId>),
    /// It answers: the map, and a begin at version 4 on any shard.
    Leads,
    /// It answers that the shard does not hold the key.
    Moved,
    /// It answers every call on a shard with this.
    Says(Box<Reply>),
    /// It takes an ingress as pending, and tells it settled as this
    /// when asked after.
    #[cfg(feature = "bft")]
    Settles(Outcome),
    /// It does not answer an ingress handed in, and tells it settled
    /// as this when asked after.
    #[cfg(feature = "bft")]
    Mute(Outcome),
    /// It never answers an ingress handed in, though it stays reachable,
    /// and tells it settled as this when asked after.
    #[cfg(feature = "bft")]
    Busy(Outcome),
    /// It never answers an ingress handed in, though it stays reachable,
    /// and tells it pending when asked after: it took the ingress, and
    /// never passed it on.
    #[cfg(feature = "bft")]
    Stalls,
    /// It settles each ingress handed in at once, at version 10 and
    /// on, in order.
    #[cfg(feature = "bft")]
    Applies,
    /// It answers a batch with one status too few, and tells each
    /// ingress settled at version 20 when asked after.
    #[cfg(feature = "bft")]
    Short,
    /// It takes a request and never answers.
    #[cfg(feature = "bft")]
    Hangs,
    /// It answers a call for a proof with these bytes, a begin at version
    /// 4, and every other call with what the fixture's ledger holds at `a`.
    #[cfg(feature = "bft")]
    Proves(Vec<u8>),
}

impl Node {
    /// A node that answers every request with `reply`.
    fn says(reply: Reply) -> Self {
        Self::Says(Box::new(reply))
    }
}

/// Nodes that do as they are told, and remember who was asked what.
#[derive(Debug)]
struct Nodes {
    behaviour: Mutex<BTreeMap<NodeId, Node>>,
    /// The nodes a map names.
    named: Vec<u8>,
    registry: Registry,
    asked: Mutex<Vec<(NodeId, Request)>>,
}

impl Nodes {
    fn new(nodes: &[(u8, Node)], registry: Registry) -> Self {
        Self {
            behaviour: Mutex::new(
                nodes
                    .iter()
                    .map(|(id, node)| (NodeId::new(u64::from(*id)), node.clone()))
                    .collect(),
            ),
            registry,
            named: vec![1, 2, 3],
            asked: Mutex::new(Vec::new()),
        }
    }

    /// Nodes whose maps name `named`.
    fn naming(mut self, named: &[u8]) -> Self {
        self.named = named.to_vec();
        self
    }

    /// The nodes asked, in order, that a request on a shard went to,
    /// other than for how its committee changed.
    fn calls(&self) -> Vec<u64> {
        self.asked
            .lock()
            .iter()
            .filter(|(_, request)| {
                matches!(request, Request::Shard(_, call) if !matches!(call, Call::Successions(_)))
            })
            .map(|(id, _)| id.get())
            .collect()
    }

    /// How many maps were asked for.
    fn maps(&self) -> usize {
        self.asked
            .lock()
            .iter()
            .filter(|(_, request)| matches!(request, Request::Map))
            .count()
    }
}

impl Reach for Nodes {
    async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
        self.asked.lock().push((node, request.clone()));
        let behaviour = self.behaviour.lock().get(&node).cloned();
        match (behaviour.unwrap_or(Node::Down), request) {
            (Node::Down, _) => Err(io::ErrorKind::NotConnected.into()),
            (Node::Loses, _) => Err(io::Error::other("lost")),
            #[cfg(feature = "bft")]
            (Node::Hangs, Request::Shard(..)) => std::future::pending().await,
            (_, Request::Map) => Ok(Reply::Map {
                registry: self.registry.clone(),
                peers: peers(&self.named),
            }),
            (Node::Follows(leader), _) => Ok(Reply::NotLeader(leader)),
            (Node::Leads, _) => Ok(Reply::Begun {
                shard: Shard::first(),
                at: Version::new(4),
            }),
            (Node::Moved, _) => Ok(Reply::Misrouted(Shard::first())),
            (Node::Says(reply), _) => Ok(*reply),
            #[cfg(feature = "bft")]
            (Node::Settles(_), Request::Shard(_, Call::Submit(_))) => {
                Ok(Reply::Status(crate::Status::Pending))
            }
            #[cfg(feature = "bft")]
            (Node::Applies, Request::Shard(_, Call::Submit(order))) => {
                let applied = |at| crate::Status::Applied(Outcome::Committed(Version::new(at)));
                match oleaph_bft::Order::decode(order) {
                    Ok(oleaph_bft::Order::Batch(batch)) => Ok(Reply::Statuses(
                        (10..).take(batch.ingresses().len()).map(applied).collect(),
                    )),
                    _ => Ok(Reply::Status(applied(10))),
                }
            }
            #[cfg(feature = "bft")]
            (Node::Applies, _) => Ok(Reply::Status(crate::Status::Pending)),
            #[cfg(feature = "bft")]
            (Node::Short, Request::Shard(_, Call::Submit(_))) => {
                Ok(Reply::Statuses(vec![crate::Status::Applied(
                    Outcome::Committed(Version::new(10)),
                )]))
            }
            #[cfg(feature = "bft")]
            (Node::Short, _) => Ok(Reply::Status(crate::Status::Applied(Outcome::Committed(
                Version::new(20),
            )))),
            #[cfg(feature = "bft")]
            (Node::Mute(_), Request::Shard(_, Call::Submit(_))) => Err(io::Error::other("mute")),
            #[cfg(feature = "bft")]
            (Node::Busy(_) | Node::Stalls, Request::Shard(_, Call::Submit(_))) => {
                std::future::pending().await
            }
            #[cfg(feature = "bft")]
            (Node::Stalls, _) => Ok(Reply::Status(crate::Status::Pending)),
            #[cfg(feature = "bft")]
            (Node::Proves(proof), Request::Shard(_, Call::Certified(_) | Call::Txn(..))) => {
                Ok(Reply::Certified(proof))
            }
            #[cfg(feature = "bft")]
            (Node::Proves(_), Request::Shard(_, Call::Begin)) => Ok(Reply::Begun {
                shard: ledger(),
                at: Version::new(4),
            }),
            #[cfg(feature = "bft")]
            (Node::Proves(_) | Node::Hangs, _) => Ok(Reply::Value(Some(b"3".to_vec()))),
            #[cfg(feature = "bft")]
            (Node::Settles(outcome) | Node::Mute(outcome) | Node::Busy(outcome), _) => {
                Ok(Reply::Status(crate::Status::Applied(outcome)))
            }
        }
    }
}

/// A clock stopped at 10 ms, unless a test moves it on, that counts its
/// pauses.
#[derive(Debug, Default)]
struct Stopped {
    pauses: Mutex<u32>,
    moved: Mutex<u64>,
    /// Waits longer than this last for good, if a test says so.
    longest: Mutex<Option<Duration>>,
}

#[cfg(feature = "bft")]
impl Stopped {
    /// Moves the clock on by `length`.
    fn move_on(&self, length: Duration) {
        let mut moved = self.moved.lock();
        *moved = moved
            .checked_add(u64::try_from(length.as_millis()).unwrap())
            .unwrap();
    }
}

impl Time for Stopped {
    fn now(&self) -> Deadline {
        Deadline::new(self.moved.lock().checked_add(10).unwrap())
    }

    async fn pause(&self, _length: Duration) {
        let mut pauses = self.pauses.lock();
        *pauses = pauses.checked_add(1).unwrap();
    }

    /// The stopped clock never moves: a future not done at once never
    /// will be in time, or its wait never ends.
    async fn within<F>(&self, limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let mut future = Box::pin(future);
        let done = future.as_mut().now_or_never();
        let lasts = self.longest.lock().is_some_and(|longest| limit > longest);
        if done.is_none() && lasts {
            return Some(future.await);
        }
        done
    }
}

fn client(nodes: Nodes, entry: &[u8]) -> Client<Nodes, Stopped> {
    Client::new(nodes, Stopped::default(), peers(entry), 7)
}

fn begin(client: &Client<Nodes, Stopped>, shard: ShardId) -> Option<Reply> {
    client.call(shard, Call::Begin).now_or_never().flatten()
}

#[test]
fn a_client_routes_each_namespace_by_its_own_shards() {
    let payments: NamespaceName = "payments".parse().unwrap();
    let id = NamespaceId::new(1);
    let namespace = (payments.clone(), Namespace::new(id, Assurance::Cft));
    let own = Shard::whole(id, ShardId::new(3));
    let mut shards = halves().to_vec();
    shards.push(own.clone());
    let ledger = NamespaceId::new(2);
    let chartered = (
        "ledger".parse().unwrap(),
        Namespace::new(ledger, Assurance::Bft),
    );
    let mix = Mix::new(ledger, NamespaceId::DEFAULT).unwrap();
    let registry = named(&shards, &[chartered, namespace], &[mix]);
    let nodes = Nodes::new(&[(1, Node::Leads)], registry);
    let client = client(nodes, &[1]);
    assert_eq!(client.namespace(&payments), None, "not learned yet");
    assert_eq!(
        client.mixed(NamespaceId::DEFAULT, ledger),
        None,
        "no leave yet"
    );
    assert_eq!(client.locate(id, b"a"), None, "no shards known");
    assert_eq!(client.partitions(id), [], "nor partitions");
    assert!(client.gateways().is_empty(), "no gateways yet");
    assert!(client.learn().now_or_never().unwrap(), "learned");
    assert_eq!(
        client.gateways(),
        [Gateway::new(node(1), REDIS.into())],
        "where node 1 serves Redis clients"
    );
    assert_eq!(client.namespace(&payments), Some(id), "by name");
    let default = NamespaceName::default_name();
    assert_eq!(
        client.namespace(&default),
        Some(NamespaceId::DEFAULT),
        "default"
    );
    assert_eq!(client.locate(id, b"a"), Some(own.id()), "its own shard");
    assert_eq!(client.located(id, b"a"), Some(own.clone()), "whole");
    assert_eq!(
        client.locate(NamespaceId::DEFAULT, b"a"),
        Some(ShardId::FIRST),
        "the same key elsewhere"
    );
    let every = [0, 16_383].map(oleaph_graph::Vgp::new);
    assert_eq!(
        client.partitions(id),
        [(every[0]..=every[1], own.id())],
        "every partition of its own shard"
    );
    assert_eq!(client.shards(), shards, "every shard, by namespace");
    assert_eq!(client.assurance(id), Some(Assurance::Cft), "cft");
    assert_eq!(client.assurance(ledger), Some(Assurance::Bft), "bft");
    assert_eq!(client.assurance(NamespaceId::new(9)), None, "unknown");
    assert!(
        client.mixed(ledger, NamespaceId::DEFAULT).is_some(),
        "leave"
    );
    assert_eq!(client.mixed(ledger, id), None, "no leave");
    assert_eq!(client.mixed(ledger, ledger), None, "not with itself");
}

#[test]
fn a_client_writes_on_the_fast_path_where_the_namespace_says_so() {
    let quick = NamespaceId::new(1);
    let slow = NamespaceId::new(2);
    let fast = Shard::whole(quick, ShardId::new(3));
    let plain = Shard::whole(slow, ShardId::new(4));
    let bft = Shard::whole(NamespaceId::new(4), ShardId::new(5));
    let namespaces = [
        (
            "quick".parse().unwrap(),
            Namespace::new(quick, Assurance::Cft),
        ),
        (
            "slow".parse().unwrap(),
            Namespace::new(slow, Assurance::Cft),
        ),
    ];
    let registry = laid(
        &[fast.clone(), plain.clone()],
        &[1, 2, 3],
        &namespaces,
        &[],
        &[quick],
    );
    let reply = Reply::Value(None);
    let nodes = Nodes::new(
        &[(1, Node::Leads), (2, Node::says(reply.clone()))],
        registry,
    );
    let client = client(nodes, &[1]);
    assert!(client.fast(fast.id()).is_none(), "not learned yet");
    assert!(client.learn().now_or_never().unwrap(), "learned");
    let first = client.fast(fast.id()).unwrap();
    let second = client.fast(fast.id()).unwrap();
    let replicas = first.replicas().clone();
    assert_eq!(first.id(), FastId::new(7, 1), "this client's first");
    assert_eq!(second.id(), FastId::new(7, 2), "then the next");
    let all: BTreeSet<NodeId> = [1, 2, 3].map(node).into();
    assert_eq!(replicas, all, "every replica witnesses");
    assert!(client.fast(plain.id()).is_none(), "not asked for");
    assert!(client.fast(bft.id()).is_none(), "unknown");
    let asked = client.call_on(fast.id(), node(2), Call::Begin);
    assert_eq!(asked.now_or_never().flatten(), Some(reply), "that node");
    let down = client.call_on(fast.id(), node(3), Call::Begin);
    assert_eq!(down.now_or_never().flatten(), None, "down");
}

#[test]
fn a_client_names_the_writes_it_gave_up_on_until_one_after_applied() {
    let quick = NamespaceId::new(1);
    let fast = Shard::whole(quick, ShardId::new(3));
    let namespace = (
        "quick".parse().unwrap(),
        Namespace::new(quick, Assurance::Cft),
    );
    let registry = laid(
        std::slice::from_ref(&fast),
        &[1, 2, 3],
        &[namespace],
        &[],
        &[quick],
    );
    let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
    assert!(client.learn().now_or_never().unwrap(), "learned");
    let seqs = |write: &Witnesses| write.given_up().clone().into_iter().collect::<Vec<_>>();
    let first = client.fast(fast.id()).unwrap();
    let second = client.fast(fast.id()).unwrap();
    client.finished(&first, Ended::GaveUp);
    client.finished(&second, Ended::GaveUp);
    let third = client.fast(fast.id()).unwrap();
    assert_eq!(seqs(&third), [1, 2], "both given up on");
    client.finished(&third, Ended::GaveUp);
    let fourth = client.fast(fast.id()).unwrap();
    assert_eq!(seqs(&fourth), [1, 2, 3], "and the third");
    client.finished(&fourth, Ended::Applied);
    let fifth = client.fast(fast.id()).unwrap();
    assert!(seqs(&fifth).is_empty(), "a write that named them applied");
    client.finished(&fifth, Ended::GaveUp);
    // The fifth write was number 5: skip to the last write within its window.
    let _skipped = client
        .fasts
        .fetch_add(FastId::WINDOW - 2, std::sync::atomic::Ordering::Relaxed);
    let within = client.fast(fast.id()).unwrap();
    assert_eq!(within.id().seq(), FastId::WINDOW + 4);
    assert_eq!(seqs(&within), [5], "the window still holds it");
    let beyond = client.fast(fast.id()).unwrap();
    assert!(seqs(&beyond).is_empty(), "a shard holds it by the window");
}

#[test]
fn a_client_learns_the_shards_from_any_node() {
    let nodes = Nodes::new(&[(1, Node::Down), (2, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1, 2]);
    assert_eq!(
        client.locate(NamespaceId::DEFAULT, b"z"),
        Some(ShardId::FIRST),
        "one shard at first"
    );
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
    let shards = client.refresh().now_or_never().unwrap();
    assert_eq!(shards, halves(), "both halves");
    assert_eq!(
        client.locate(NamespaceId::DEFAULT, b"a"),
        Some(ShardId::FIRST),
        "left"
    );
    assert_eq!(
        client.locate(NamespaceId::DEFAULT, b"z"),
        Some(ShardId::new(2)),
        "right"
    );
    assert_eq!(
        client.reach.maps(),
        2,
        "asked the first node, then the next"
    );
}

#[test]
fn a_client_keeps_its_map_when_no_node_answers() {
    let nodes = Nodes::new(&[(1, Node::Down)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert!(!client.learn().now_or_never().unwrap(), "no map");
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
}

#[test]
fn a_registry_that_misses_keys_is_not_routed_by() {
    let [left, _] = halves();
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&[left]));
    let client = client(nodes, &[1]);
    assert!(client.learn().now_or_never().unwrap(), "a map");
    assert_eq!(client.shards(), [Shard::first()], "still the founding map");
}

#[test]
fn a_call_follows_the_leader_named_and_goes_there_next() {
    let nodes = Nodes::new(
        &[
            (1, Node::Follows(Some(node(3)))),
            (2, Node::Follows(Some(node(3)))),
            (3, Node::Leads),
        ],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1]);
    assert!(client.learn().now_or_never().unwrap(), "learned");
    let begun = Reply::Begun {
        shard: Shard::first(),
        at: Version::new(4),
    };
    assert_eq!(begin(&client, ShardId::FIRST), Some(begun.clone()), "begun");
    assert_eq!(client.reach.calls(), [1, 3], "redirected once");
    assert_eq!(
        *client.time.pauses.lock(),
        0,
        "a named leader is asked at once"
    );
    assert_eq!(begin(&client, ShardId::FIRST), Some(begun), "again");
    assert_eq!(client.reach.calls(), [1, 3, 3], "straight to the leader");
}

#[test]
fn a_call_tries_each_replica_and_pauses_before_unnamed_ones() {
    let nodes = Nodes::new(
        &[(1, Node::Down), (2, Node::Follows(None)), (3, Node::Leads)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[3]);
    assert!(client.learn().now_or_never().unwrap(), "learned");
    assert!(begin(&client, ShardId::FIRST).is_some(), "answered");
    assert_eq!(client.reach.calls(), [1, 2, 3], "every replica in turn");
    assert_eq!(*client.time.pauses.lock(), 2, "a pause after each miss");
}

#[cfg(feature = "bft")]
#[test]
fn a_name_it_does_not_know_is_asked_about_once_more() {
    let notes = Namespace::new(NamespaceId::new(3), Assurance::Cft);
    let names = [("notes".parse().unwrap(), notes)];
    let up = named(&[Shard::first()], &names, &[]);
    let learned = client(Nodes::new(&[(1, Node::Leads)], up), &[1]);
    let resolve = |client: &Client<Nodes, Stopped>, name: &str| {
        let name = name.parse().unwrap();
        client.resolve(&name).now_or_never().unwrap()
    };
    let made_since = resolve(&learned, "notes");
    assert_eq!(made_since, Ok(NamespaceId::new(3)), "made since it looked");
    let unnamed = resolve(&learned, "nowhere");
    assert_eq!(unnamed, Err(Unresolved::Unnamed), "no such name");
    let down = Nodes::new(&[(1, Node::Down)], registry(&[Shard::first()]));
    let unanswered = resolve(&client(down, &[1]), "notes");
    assert_eq!(unanswered, Err(Unresolved::Unanswered), "nobody to ask");
}

/// Has node 1 do as `first` does and node 2 lead, and makes `command` on
/// the first shard: the reply, and the first two nodes asked.
fn proposed(first: Node, command: Command) -> (Option<Reply>, Vec<u64>) {
    let nodes = Nodes::new(&[(1, first), (2, Node::Leads)], registry(&[Shard::first()]));
    let client = client(nodes, &[2, 1]);
    assert!(client.learn().now_or_never().unwrap(), "learned");
    let reply = client
        .call(ShardId::FIRST, Call::Propose(command))
        .now_or_never()
        .unwrap();
    let mut asked = client.reach.calls();
    asked.truncate(2);
    (reply, asked)
}

#[test]
fn a_write_that_may_have_applied_is_not_made_again() {
    let write = || Command::Kv(WriteBatch::new().put("k", "v"));
    assert_eq!(
        proposed(Node::Loses, write()),
        (Some(Reply::Discarded(None)), vec![1]),
        "its answer was lost"
    );
    let dropped = Reply::Discarded(Some(node(2)));
    assert_eq!(
        proposed(Node::says(dropped.clone()), write()),
        (Some(dropped), vec![1]),
        "its leader lost its lead"
    );
    assert_eq!(
        proposed(Node::Down, write()).1,
        [1, 2],
        "one that got to no node is"
    );
}

#[test]
fn a_step_that_may_have_applied_is_made_again() {
    let dropped = Node::says(Reply::Discarded(Some(node(2))));
    for first in [Node::Loses, dropped] {
        assert_eq!(proposed(first, Command::Tick).1, [1, 2], "asked again");
    }
}

#[test]
fn a_coordinator_pauses_on_the_client_s_clock() {
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&[Shard::first()]));
    let client = client(nodes, &[1]);
    client.pause(Duration::from_secs(1)).now_or_never().unwrap();
    assert_eq!(*client.time.pauses.lock(), 1, "paused");
}

#[test]
fn a_call_on_unknown_nodes_tries_every_peer() {
    let nodes = Nodes::new(
        &[(1, Node::Down), (2, Node::Leads)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2]);
    assert!(begin(&client, ShardId::new(9)).is_some(), "answered");
    assert_eq!(client.reach.calls(), [1, 2], "the entry nodes in turn");
}

#[test]
fn a_leader_that_stops_answering_is_not_asked_first_again() {
    for gone in [Node::Down, Node::Loses] {
        let nodes = Nodes::new(
            &[
                (1, Node::Leads),
                (2, Node::Follows(None)),
                (3, Node::Follows(None)),
            ],
            registry(&[Shard::first()]),
        );
        let client = client(nodes, &[1, 2, 3]);
        let shard = ShardId::FIRST;
        assert!(begin(&client, shard).is_some(), "the leader");
        {
            let mut behaviour = client.reach.behaviour.lock();
            drop(behaviour.insert(node(1), Node::Follows(None)));
            drop(behaviour.insert(node(2), Node::Leads));
        }
        assert!(begin(&client, shard).is_some(), "the next leader");
        drop(client.reach.behaviour.lock().insert(node(2), gone));
        assert_eq!(begin(&client, shard), None, "nobody leads");
        let before = client.reach.calls().len();
        assert_eq!(begin(&client, shard), None, "still nobody");
        let first = client.reach.calls().get(before).copied();
        assert_eq!(first, Some(1), "not the one that did not answer");
    }
}

#[test]
fn a_call_no_leader_answers_gives_up() {
    let nodes = Nodes::new(&[(1, Node::Follows(None))], registry(&[Shard::first()]));
    let client = client(nodes, &[1]);
    assert_eq!(begin(&client, ShardId::FIRST), None, "no answer");
    let tries = u32::try_from(ROUTE_TRIES).unwrap();
    assert_eq!(*client.time.pauses.lock(), tries, "every try");
    assert_eq!(client.reach.calls().len(), ROUTE_TRIES, "every try asked");
}

#[test]
fn a_leader_named_that_the_client_cannot_reach_is_skipped() {
    let nodes = Nodes::new(
        &[(1, Node::Follows(Some(node(8)))), (2, Node::Leads)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2]);
    assert!(begin(&client, ShardId::FIRST).is_some(), "answered");
    assert_eq!(client.reach.calls(), [1, 2], "node 8 has no peer");
}

#[test]
fn a_misrouted_reply_makes_the_client_learn_the_shards() {
    let nodes = Nodes::new(&[(1, Node::Moved)], registry(&halves()));
    let client = client(nodes, &[1]);
    let reply = begin(&client, ShardId::FIRST);
    assert_eq!(reply, Some(Reply::Misrouted(Shard::first())), "misrouted");
    assert_eq!(client.reach.maps(), 1, "learned afresh");
    assert_eq!(
        client.locate(NamespaceId::DEFAULT, b"z"),
        Some(ShardId::new(2)),
        "the split"
    );
}

fn read() -> Call {
    Call::Get {
        at: Version::new(3),
        key: b"k".to_vec(),
    }
}

fn value(byte: u8) -> Reply {
    Reply::Value(Some(vec![byte]))
}

/// `client`, given [`ledger`]'s charter, which names the committee of
/// nodes 1 to 4.
#[cfg(feature = "bft")]
fn anchored(client: Client<Nodes, Stopped>) -> Client<Nodes, Stopped> {
    let charter = oleaph_meta::global::Standing::new(
        oleaph_bft::Epoch::FIRST,
        crate::proved::fixture::vouchers(),
        peers(&[1, 2, 3, 4]),
    );
    let at = (ledger().namespace(), ledger().id());
    client.anchored(&"ledger".parse().unwrap(), at, charter)
}

/// A client given the charter of the committee of nodes 1 to 4, which
/// behave as `nodes` says.
#[cfg(feature = "bft")]
fn committee(nodes: &[(u8, Node)]) -> Client<Nodes, Stopped> {
    let mut all = vec![(5, Node::Leads)];
    all.extend_from_slice(nodes);
    let reach = Nodes::new(&all, chartered(&[1, 2, 3, 4])).naming(&[1, 2, 3, 4, 5]);
    let client = anchored(client(reach, &[5]));
    assert!(client.learn().now_or_never().unwrap(), "learned");
    client
}

/// The members a committee read asks when none proves its answer:
/// `first` for a proof, then those `agreed` asks.
#[cfg(feature = "bft")]
fn unproved(first: u64, agreed: &[u64]) -> Vec<u64> {
    [&[first], agreed].concat()
}

#[test]
fn a_committee_only_a_region_meta_tells_of_is_not_asked() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(value(6)))).collect();
    let reach = Nodes::new(&nodes, chartered(&[1, 2, 3, 4])).naming(&[1, 2, 3, 4]);
    let client = client(reach, &[1]);
    let name = "ledger".parse().unwrap();
    assert!(!client.unanchored(&name), "not heard of");
    assert!(client.learn().now_or_never().unwrap(), "learned");
    assert_eq!(
        client.namespace(&name),
        Some(ledger().namespace()),
        "by name"
    );
    assert!(client.unanchored(&name), "with no charter");
    assert_eq!(client.usable(&name), None, "nor used");
    let default = NamespaceName::default_name();
    assert!(!client.unanchored(&default), "a crash fault tolerant one");
    assert_eq!(client.usable(&default), Some(NamespaceId::DEFAULT));
    let refused = Reply::Failed(format!(
        "no charter vouches for {}'s committee",
        ledger().id()
    ));
    assert_eq!(agreed(&client, read()), Some(refused.clone()), "a read");
    let write = Call::Propose(Command::Kv(WriteBatch::new()));
    assert_eq!(agreed(&client, write), Some(refused), "a write");
    assert_eq!(client.reach.calls(), [0_u64; 0], "no one asked");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_with_a_charter_believes_no_region_meta_about_its_namespace() {
    let name: NamespaceName = "ledger".parse().unwrap();
    let elsewhere = Shard::whole(ledger().namespace(), ShardId::new(6));
    let renumbered = Shard::whole(NamespaceId::new(3), ShardId::new(7));
    let cft = |shard: &Shard| Namespace::new(shard.namespace(), Assurance::Cft);
    let region = |shard: &Shard, namespace| {
        placed(
            std::slice::from_ref(shard),
            &[6, 7, 8, 9],
            &[(name.clone(), namespace)],
            &[],
        )
    };
    for (heard, told) in [
        (chartered(&[6, 7, 8, 9]), "another committee"),
        (
            region(&ledger(), cft(&ledger())),
            "a crash fault tolerant one",
        ),
        (region(&elsewhere, cft(&elsewhere)), "another shard"),
        (region(&renumbered, cft(&renumbered)), "another id"),
    ] {
        let honest = (1..=4).map(|id| (id, Node::says(value(1))));
        let lying = (6..=9).map(|id| (id, Node::says(value(6))));
        let nodes: Vec<_> = honest.chain(lying).collect();
        let reach = Nodes::new(&nodes, heard).naming(&[6, 7, 8, 9]);
        let client = anchored(client(reach, &[6]));
        assert!(client.learn().now_or_never().unwrap(), "learned");
        assert_eq!(
            client.namespace(&name),
            Some(ledger().namespace()),
            "{told}"
        );
        assert!(!client.unanchored(&name), "{told}");
        assert_eq!(
            client.assurance(ledger().namespace()),
            Some(Assurance::Bft),
            "{told}"
        );
        assert_eq!(
            client.locate(ledger().namespace(), b"a"),
            Some(ledger().id()),
            "{told}"
        );
        assert!(client.fast(ledger().id()).is_none(), "{told}");
        assert_eq!(
            client.holders(ledger().id()),
            Some((1..=4).map(node).collect()),
            "{told}"
        );
        assert_eq!(agreed(&client, read()), Some(value(1)), "{told}");
        assert_eq!(client.reach.calls(), unproved(1, &[1, 2]), "{told}");
    }
}

#[cfg(feature = "bft")]
#[test]
fn a_member_is_reached_where_the_charter_says() {
    let mut region = peers(&[1, 2, 3, 4]);
    let fake = peer(9);
    for told in region.values_mut() {
        *told = fake.clone();
    }
    let client = anchored(Client::new(
        Nodes::new(&[], chartered(&[1, 2, 3, 4])),
        Stopped::default(),
        region,
        7,
    ));
    assert_eq!(
        client.keeper(ledger().id(), node(2)),
        Some((node(2), peer(2))),
        "the charter's"
    );
    assert_eq!(client.keeper(ledger().id(), node(5)), None, "no member");
    assert_eq!(
        client.keeper(ShardId::FIRST, node(2)),
        Some((node(2), fake)),
        "the region meta's, for its own shards"
    );
}

fn agreed(client: &Client<Nodes, Stopped>, call: Call) -> Option<Reply> {
    ready(client.call(ledger().id(), call)).flatten()
}

/// What `future` comes to, polled until ready, if it is within a few
/// polls: the nodes answer at once, and a write yields once.
fn ready<F: Future>(future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    (0..8).find_map(|_| match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(output) => Some(output),
        std::task::Poll::Pending => None,
    })
}

#[cfg(feature = "bft")]
#[test]
fn a_follower_takes_the_listing_of_the_first_member_that_gives_one_it_would_take() {
    let empty = oleaph_bft::Listed::new(Vec::new()).unwrap();
    let mut bytes = Vec::new();
    empty.encode(&mut bytes).unwrap();
    let client = committee(&[
        (1, Node::Down),
        (2, Node::says(Reply::Uncertified)),
        (3, Node::says(Reply::Listed(vec![9]))),
        (4, Node::says(Reply::Listed(bytes))),
    ]);
    let members = || (1..=4).map(NodeId::new);
    let spans = vec![Span::FULL];
    let taken = client
        .listed(ledger().id(), members(), spans.clone(), |_| true)
        .now_or_never()
        .unwrap();
    assert_eq!(taken, Some(empty), "the last member's");
    assert_eq!(client.reach.calls(), [1, 2, 3, 4], "each in turn");
    let refused = client
        .listed(ledger().id(), members(), spans, |_| false)
        .now_or_never()
        .unwrap();
    assert_eq!(refused, None, "none the shard would take");
}

#[cfg(feature = "bft")]
#[test]
fn a_committee_s_read_holds_once_f_plus_one_agree() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::says(value(1))),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    assert_eq!(agreed(&client, read()), Some(value(1)), "agreed");
    assert_eq!(client.reach.calls(), unproved(1, &[1, 2]), "f + 1 asked");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_in_a_node_asks_that_node_first_and_the_next_after() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(value(1)))).collect();
    let client = committee(&nodes).beside(NodeId::new(3));
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.calls(), unproved(3, &[3, 4]));
    assert_eq!(agreed(&client, read()), Some(value(1)), "again");
    let again = client.reach.calls().split_off(3);
    assert_eq!(again, unproved(3, &[3, 4]), "though it proved nothing");
    let elsewhere = committee(&nodes).beside(NodeId::new(5));
    assert_eq!(agreed(&elsewhere, read()), Some(value(1)));
    assert_eq!(elsewhere.reach.calls(), unproved(1, &[1, 2]), "no member");
}

#[cfg(feature = "bft")]
#[test]
fn a_write_from_a_node_that_keeps_the_shard_goes_to_that_node() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(value(1)))).collect();
    let client = committee(&nodes).beside(NodeId::new(3));
    let _reply = agreed(&client, write());
    assert_eq!(client.reach.calls(), [3]);
}

#[cfg(feature = "bft")]
#[test]
fn a_member_that_does_not_answer_soon_has_another_asked_beside_it() {
    let client = committee(&[
        (1, Node::Hangs),
        (2, Node::says(value(1))),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    let asked = || {
        let before = client.reach.calls().len();
        assert_eq!(agreed(&client, read()), Some(value(1)));
        client.reach.calls().split_off(before)
    };
    assert_eq!(asked(), unproved(1, &[1, 2, 3]), "one more");
    client.time.move_on(Duration::from_secs(3));
    assert_eq!(asked(), unproved(2, &[1, 2, 3]), "is it back?");
    assert_eq!(asked(), unproved(3, &[2, 3]), "it went away");
}

#[cfg(feature = "bft")]
#[test]
fn a_member_the_others_did_not_wait_for_is_missed_all_the_same() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::Hangs),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    *client.time.longest.lock() = Some(crate::signed::STATUS_PAUSE);
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.calls(), unproved(1, &[1, 2, 3]), "one more");
    client.time.move_on(Duration::from_secs(3));
    let is_away = |id| {
        client
            .absent
            .all_away([&NodeId::new(id)], client.time.now())
    };
    assert_eq!([1, 2, 3].map(is_away), [false, true, false]);
}

#[cfg(feature = "bft")]
#[test]
fn a_client_in_a_node_is_told_what_that_node_applied_while_its_word_counts() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::Proves(proof()))).collect();
    let applied = |client: &Client<Nodes, Stopped>| ready(client.applied(ledger().id())).flatten();
    let alone = committee(&nodes);
    assert_eq!(applied(&alone), None, "in no node");
    let client = alone.beside(NodeId::new(2));
    let newest = Some((ledger(), Version::new(4)));
    assert_eq!(applied(&client), newest);
    assert_eq!(client.reach.calls(), [2, 2], "no one else is asked");
    let wrote = |at| Reply::Applied(Outcome::Committed(Version::new(at)));
    client.provers.lock().wrote(ledger().id(), &wrote(4));
    assert_eq!(applied(&client), newest, "with this client's writes");
    client.provers.lock().wrote(ledger().id(), &wrote(5));
    assert_eq!(applied(&client), None, "without its last");
    // The fixture's state was attested after 1,000 s.
    let stale = committee(&nodes).beside(NodeId::new(2));
    stale.time.move_on(Duration::from_secs(1_021));
    assert_eq!(applied(&stale), None, "the others may be further on");
}

#[cfg(feature = "bft")]
#[test]
fn a_lying_member_is_outvoted() {
    let client = committee(&[
        (1, Node::says(value(6))),
        (2, Node::says(value(1))),
        (3, Node::says(value(1))),
        (4, Node::Down),
    ]);
    assert_eq!(agreed(&client, read()), Some(value(1)), "the honest value");
    assert_eq!(
        client.reach.calls(),
        unproved(1, &[1, 2, 3]),
        "one more asked"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_member_behind_or_down_is_replaced() {
    let ahead = Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
        at: Version::new(3),
        newest: Version::new(2),
    }));
    let client = committee(&[
        (1, Node::Down),
        (2, Node::says(ahead)),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    assert_eq!(agreed(&client, read()), Some(value(1)), "filled in");
    assert_eq!(
        client.reach.calls(),
        unproved(1, &[1, 2, 3, 4]),
        "every member"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_member_whose_answer_was_lost_is_asked_once_more_and_no_more() {
    let begun = Node::says(Reply::Begun {
        shard: ledger(),
        at: Version::new(4),
    });
    let client = committee(&[
        (1, Node::Down),
        (2, Node::Down),
        (3, begun.clone()),
        (4, begun),
    ]);
    assert_eq!(
        agreed(&client, Call::Begin),
        None,
        "two of the three needed"
    );
    let mut calls = client.reach.calls();
    let _proof = calls.remove(0);
    calls.sort_unstable();
    assert_eq!(
        calls,
        [1, 1, 2, 2, 3, 4],
        "each lost answer asked again once"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_committee_that_does_not_agree_is_not_believed() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::says(value(2))),
        (3, Node::says(value(3))),
        (4, Node::Down),
    ]);
    assert_eq!(agreed(&client, read()), None, "no two alike");
}

#[cfg(feature = "bft")]
#[test]
fn a_committee_s_begin_takes_a_version_an_honest_member_reached() {
    let begun = |at| {
        Node::says(Reply::Begun {
            shard: ledger(),
            at: Version::new(at),
        })
    };
    let client = committee(&[(1, begun(100)), (2, begun(7)), (3, begun(9)), (4, begun(8))]);
    assert_eq!(
        agreed(&client, Call::Begin),
        Some(Reply::Begun {
            shard: ledger(),
            at: Version::new(9),
        }),
        "the second highest"
    );
    assert_eq!(
        client.reach.calls(),
        unproved(1, &[1, 2, 3]),
        "2f + 1 asked"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_proposal_goes_to_one_replica_of_a_committee() {
    let applied = Reply::Applied(Outcome::Committed(Version::new(4)));
    let client = committee(&[
        (1, Node::says(applied.clone())),
        (2, Node::says(value(1))),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    let command = Command::Kv(WriteBatch::new());
    assert_eq!(
        agreed(&client, Call::Propose(command)),
        Some(applied),
        "routed"
    );
    assert_eq!(client.reach.calls(), [1], "one replica");
}

#[cfg(feature = "bft")]
fn signing(nodes: &[(u8, Node)]) -> Client<Nodes, Stopped> {
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]);
    committee(nodes).signing(crate::Signer::key(key))
}

#[cfg(feature = "bft")]
fn write() -> Call {
    Call::Propose(Command::Kv(WriteBatch::new().put("k", "v")))
}

#[cfg(feature = "bft")]
#[test]
fn a_signed_write_settles_once_f_plus_one_agree() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Settles(committed.clone())),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "applied"
    );
    assert_eq!(
        client.reach.calls(),
        [1, 2, 1, 2],
        "handed to f + 1, then watched by f + 1"
    );
    let asked = client.reach.asked.lock().clone();
    let submits: Vec<&Vec<u8>> = asked
        .iter()
        .filter_map(|(_, request)| {
            if let Request::Shard(_, Call::Submit(order)) = request {
                Some(order)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(submits.len(), 1, "one hands it in");
    let Ok(oleaph_bft::Order::Command(signed)) = oleaph_bft::Order::decode(submits[0]) else {
        panic!("not a signed ingress");
    };
    let keys = oleaph_crypto::Trust::keys_only();
    assert!(
        signed
            .verify(&ledger(), oleaph_bft::Time::new(0), &keys)
            .is_ok(),
        "signed for the shard written"
    );
}

#[cfg(feature = "bft")]
#[test]
fn writes_take_turns_at_the_members_that_carry_them() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Settles(committed.clone())),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed)),
    ]);
    for _ in 0..4 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    let handed: Vec<u64> = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .map(|(id, _)| id.get())
        .collect();
    assert_eq!(
        handed,
        [1, 2, 3, 4],
        "each write goes to one member, the next in turn"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_member_that_answers_nothing_for_a_while_is_handed_writes_only_now_and_then() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Down),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed)),
    ]);
    let handed = |of: &Client<Nodes, Stopped>| -> Vec<u64> {
        of.reach
            .asked
            .lock()
            .iter()
            .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
            .map(|(id, _)| id.get())
            .collect()
    };
    for _ in 0..4 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    assert_eq!(handed(&client), [1, 3, 2, 3, 4], "replaced on its turn");
    client.time.move_on(Duration::from_secs(3));
    client.reach.asked.lock().clear();
    for _ in 0..8 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    assert_eq!(
        handed(&client),
        [1, 3, 2, 3, 4, 2, 2, 3, 4],
        "asked once to see whether it is back, then passed over"
    );
}

#[cfg(feature = "bft")]
#[test]
fn writes_that_come_together_are_signed_together() {
    let client = signing(&[
        (1, Node::Applies),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let writes = (0..3).map(|_| client.call(ledger().id(), write()));
    let told = ready(futures_util::future::join_all(writes)).unwrap();
    let applied = |at| Some(Reply::Applied(Outcome::Committed(Version::new(at))));
    assert_eq!(
        told,
        [applied(10), applied(11), applied(12)],
        "each its own"
    );
    let asked = client.reach.asked.lock().clone();
    let orders: Vec<oleaph_bft::Order> = asked
        .iter()
        .filter_map(|(_, request)| match request {
            Request::Shard(_, Call::Submit(order)) => oleaph_bft::Order::decode(order).ok(),
            Request::Map | Request::Shard(..) | Request::Judge(_) => None,
        })
        .collect();
    // The members watching here never learn of what another member took,
    // so the batch goes to one more once a watch ends unsettled.
    assert_eq!(orders.len(), 2, "one member, then the next, take one batch");
    assert_eq!(orders[0], orders[1], "the same batch");
    let oleaph_bft::Order::Batch(batch) = &orders[0] else {
        panic!("a batch: {orders:?}");
    };
    let keys = oleaph_crypto::Trust::keys_only();
    assert_eq!(
        batch
            .clone()
            .verified(&ledger(), oleaph_bft::Time::new(0), &keys)
            .map(|ingresses| ingresses.len()),
        Ok(3),
        "signed together for the shard"
    );
    // More than a batch holds go in two.
    let most = oleaph_bft::SignedBatch::MAX;
    let many = (0..most + 2).map(|_| client.call(ledger().id(), write()));
    let all = ready(futures_util::future::join_all(many)).unwrap();
    assert!(all.iter().all(Option::is_some), "all applied: {all:?}");
    assert_eq!(all.last(), Some(&applied(11)), "the second of two");
    // Those that do not fit in a batch together go in more.
    let long = || {
        let value = vec![0; oleaph_bft::SignedBatch::ROOM];
        Call::Propose(Command::Kv(WriteBatch::new().put("k", value)))
    };
    let longs = (0..3).map(|_| client.call(ledger().id(), long()));
    let each = ready(futures_util::future::join_all(longs)).unwrap();
    assert_eq!(each, [applied(10), applied(10), applied(10)], "each alone");
    // One alone goes as a command.
    let alone = ready(client.call(ledger().id(), write())).flatten();
    assert_eq!(alone, applied(10), "applied");
}

#[cfg(feature = "bft")]
#[test]
fn statuses_that_do_not_match_the_batch_are_asked_after() {
    let client = signing(&[
        (1, Node::Short),
        (2, Node::Short),
        (3, Node::Short),
        (4, Node::Short),
    ]);
    let writes = (0..3).map(|_| client.call(ledger().id(), write()));
    let told = ready(futures_util::future::join_all(writes)).unwrap();
    let asked = Some(Reply::Applied(Outcome::Committed(Version::new(20))));
    assert_eq!(
        told,
        [asked.clone(), asked.clone(), asked],
        "each asked after"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_member_cannot_lie_about_a_write() {
    let committed = Outcome::Committed(Version::new(5));
    let forged = Reply::Status(crate::Status::Applied(Outcome::Committed(Version::new(9))));
    let client = signing(&[
        (1, Node::says(forged)),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Down),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "outvoted"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_write_the_committee_refuses_is_told_as_it_is() {
    let failed = Reply::Failed("no".to_owned());
    let client = signing(&[
        (1, Node::says(failed.clone())),
        (2, Node::says(failed.clone())),
        (3, Node::Down),
        (4, Node::Down),
    ]);
    assert_eq!(agreed(&client, write()), Some(failed), "failed");
}

#[cfg(feature = "bft")]
#[test]
fn a_write_that_stays_pending_gives_up() {
    let pending = Node::says(Reply::Status(crate::Status::Pending));
    let client = signing(&[
        (1, pending.clone()),
        (2, pending.clone()),
        (3, pending.clone()),
        (4, pending),
    ]);
    assert_eq!(agreed(&client, write()), None, "never settled");
    assert_eq!(
        u128::from(*client.time.pauses.lock()),
        crate::signed::STATUS_POLLS,
        "a pause after each watch that ended at once"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_write_members_are_slow_to_settle_is_handed_to_no_more_of_them() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Busy(committed.clone())),
        (2, Node::Busy(committed.clone())),
        (3, Node::Busy(committed.clone())),
        (4, Node::Busy(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "watched until applied"
    );
    let handed = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .count();
    assert_eq!(handed, 1, "one carries it, and no one else");
}

#[cfg(feature = "bft")]
#[test]
fn a_write_that_does_not_settle_goes_to_one_more_member_after_ever_longer() {
    let client = signing(&[
        (1, Node::Stalls),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let applied = agreed(&client, write());
    assert!(
        matches!(applied, Some(Reply::Applied(_))),
        "applied once two members it went to settle it: {applied:?}"
    );
    let handed: Vec<u64> = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .map(|(id, _)| id.get())
        .collect();
    assert_eq!(handed, [1, 2, 3], "one more member at a time");
    assert_eq!(
        *client.time.pauses.lock(),
        4,
        "a pause each round until the second member more"
    );
    let rounds: Vec<_> = (0..20)
        .filter_map(|round| Some((round, super::handed_on(round)?)))
        .collect();
    assert_eq!(rounds, [(2, 1), (4, 2), (8, 3), (16, 4)]);
}

#[cfg(feature = "bft")]
#[test]
fn a_write_handed_in_unanswered_is_asked_after() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Mute(committed.clone())),
        (2, Node::Mute(committed.clone())),
        (3, Node::Mute(committed.clone())),
        (4, Node::Mute(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "applied"
    );
    assert_eq!(
        *client.time.pauses.lock(),
        0,
        "watched at once, and told before any pause"
    );
    let watched = client.reach.asked.lock().iter().any(|(_, request)| {
        matches!(
            request,
            Request::Shard(_, Call::Watch { within, .. }) if *within == crate::signed::WATCH
        )
    });
    assert!(watched, "watched, not asked");
}

#[cfg(feature = "bft")]
#[test]
fn a_write_a_member_holds_no_replica_for_goes_to_the_next_at_once() {
    let client = signing(&[
        (1, Node::says(Reply::NoReplica)),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let applied = agreed(&client, write());
    assert!(matches!(applied, Some(Reply::Applied(_))), "{applied:?}");
    let handed: Vec<u64> = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .map(|(id, _)| id.get())
        .collect();
    assert_eq!(handed, [1, 3, 2], "the next at once, one more later");
    assert_eq!(
        *client.time.pauses.lock(),
        2,
        "no longer than had the first one held a replica"
    );
}

/// A proof of what the fixture's ledger of [`ledger`] holds at `a`.
#[cfg(feature = "bft")]
fn proof() -> Vec<u8> {
    use crate::proved::fixture::{ATTESTED, certified, encoded};
    let key = Span::new("a", End::Before(b"a\0".to_vec())).unwrap();
    let kept = crate::proved::fixture::ledger(ledger());
    encoded(&certified(&kept, &oleaph_bft::Claim::Keys(key), ATTESTED))
}

#[cfg(feature = "bft")]
fn get_a() -> Call {
    Call::Get {
        at: Version::new(3),
        key: b"a".to_vec(),
    }
}

#[cfg(feature = "bft")]
#[test]
fn one_member_s_proof_answers_a_read() {
    let proves = Node::Proves(proof());
    let client = committee(&[
        (1, proves.clone()),
        (2, proves.clone()),
        (3, proves.clone()),
        (4, proves),
    ]);
    let three = Some(Reply::Value(Some(b"3".to_vec())));
    assert_eq!(agreed(&client, get_a()), three, "proved");
    assert_eq!(client.reach.calls(), [1], "by the charter's committee");
    assert_eq!(agreed(&client, get_a()), three, "again");
    assert_eq!(client.reach.calls(), [1, 1], "the same member");
}

/// What proves nothing is asked of the member that proves the rest.
#[cfg(feature = "bft")]
#[test]
fn one_member_hints_at_what_is_locked() {
    let told = Reply::Locked(Vec::new());
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(told.clone()))).collect();
    let client = committee(&nodes);
    let asked = agreed(&client, Call::Locked(vec![Span::FULL]));
    assert_eq!(asked, Some(told));
    assert_eq!(client.reach.calls(), [1], "no other has to agree");

    // One that is silent holds back one call only.
    let _silent = client.reach.behaviour.lock().remove(&NodeId::new(1));
    let ask = || agreed(&client, Call::Locked(vec![Span::FULL]));
    assert_eq!(ask(), None);
    assert!(ask().is_some());
    assert_eq!(client.reach.calls(), [1, 1, 2]);
}

/// The reply a client passes on is the proof itself, once it shows the
/// transaction as far on as was asked, and nothing short of that.
#[cfg(feature = "bft")]
#[test]
fn a_transaction_s_proof_is_passed_on_once_it_came_as_far_as_asked() {
    use crate::proved::fixture::{ATTESTED, certified, encoded, ledger_after};
    let id = TxnId::new(7);
    let mut draft = Draft::new(Version::new(3));
    draft.put("d", "d");
    let namespace = ledger().namespace();
    let (primary, part) = (Primary::new(namespace, "d"), draft.into_part(namespace));
    let prepare = Prepare::alone(id, primary, Deadline::new(1_000), part).unwrap();
    let kept = ledger_after(ledger(), Some(Command::Prepare(prepare)));
    let proof = encoded(&certified(&kept, &oleaph_bft::Claim::Txn(id), ATTESTED));
    let proves = Node::Proves(proof.clone());
    let client = committee(&[
        (1, proves.clone()),
        (2, proves.clone()),
        (3, proves.clone()),
        (4, proves),
    ]);
    let prepared = agreed(&client, Call::Txn(id, Progress::Prepared));
    assert_eq!(prepared, Some(Reply::Certified(proof.clone())), "it is");
    let any = agreed(&client, Call::Txn(id, Progress::Any));
    assert_eq!(any, Some(Reply::Certified(proof.clone())), "as it is");
    let decided = agreed(&client, Call::Txn(id, Progress::Decided));
    assert_ne!(decided, Some(Reply::Certified(proof)), "it is not yet");
}

/// A proof of where a shard stands says so also of a transaction that
/// never began there, and is asked for until a member tells one that the
/// shard's committee vouches for.
#[cfg(feature = "bft")]
#[test]
fn a_shard_s_standing_is_proved_with_no_trace_of_the_transaction_asked_for() {
    use crate::proved::fixture::{ATTESTED, certified, encoded, vouchers};
    let id = TxnId::new(7);
    let kept = crate::proved::fixture::ledger(ledger());
    let proof = |claim: &oleaph_bft::Claim| encoded(&certified(&kept, claim, ATTESTED));
    let shows = proof(&oleaph_bft::Claim::Txn(id));
    let mut forged = shows.clone();
    *forged.last_mut().unwrap() ^= 1;
    let client = committee(&[
        (1, Node::Proves(forged)),
        (2, Node::says(Reply::Uncertified)),
        (3, Node::Proves(shows.clone())),
        (4, Node::Proves(shows.clone())),
    ]);
    let peers = client.known.lock().peers.clone();
    let standing = oleaph_meta::global::Standing::new(oleaph_bft::Epoch::FIRST, vouchers(), peers);
    let stands = |shard| client.stands(shard, &standing, id).now_or_never().unwrap();
    let told = stands(ledger().id()).unwrap();
    assert_eq!(encoded(&told), shows);
    assert_eq!(client.reach.calls().len(), 3, "until one checks");
    assert_eq!(told.claimed_txn(id), None, "it never began");
    let elsewhere = ShardId::new(ledger().id().get() + 1);
    assert_eq!(stands(elsewhere), None, "a proof of another shard");
}

#[cfg(feature = "bft")]
#[test]
fn a_forged_proof_is_not_believed_and_its_member_not_asked_next() {
    let mut forged = proof();
    let last = forged.last_mut().unwrap();
    *last ^= 1;
    let honest = Node::Proves(proof());
    let client = committee(&[
        (1, Node::Proves(forged)),
        (2, honest.clone()),
        (3, honest.clone()),
        (4, honest),
    ]);
    let three = Some(Reply::Value(Some(b"3".to_vec())));
    assert_eq!(agreed(&client, get_a()), three, "f + 1 alike");
    assert_eq!(
        client.reach.calls(),
        unproved(1, &[1, 2]),
        "a proof, then f + 1 to agree"
    );
    assert_eq!(agreed(&client, get_a()), three, "proved");
    assert_eq!(
        client.reach.calls().get(3..),
        Some([2].as_slice()),
        "the next member"
    );
}

#[cfg(feature = "bft")]
#[test]
fn a_proof_of_another_committee_makes_the_client_ask_how_the_shard_went_on() {
    use crate::proved::fixture::{ATTESTED, ledger as fixture};
    let other = oleaph_bft::Domain::new([9; 32]);
    let kept = fixture(ledger());
    let key = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]);
    let signers = [(NodeId::new(1), key)];
    let certificate = crate::proved::fixture::certificate(&kept, signers, other, ATTESTED);
    let claim = oleaph_bft::Claim::Keys(Span::new("a", End::Before(b"a\0".to_vec())).unwrap());
    let certified = oleaph_bft::Certified::new(kept.prove(&claim).unwrap(), certificate);
    let proves = Node::Proves(crate::proved::fixture::encoded(&certified));
    let client = committee(&[
        (1, proves.clone()),
        (2, proves.clone()),
        (3, proves.clone()),
        (4, proves),
    ]);
    let three = Some(Reply::Value(Some(b"3".to_vec())));
    assert_eq!(agreed(&client, get_a()), three, "f + 1 alike");
    let asked = client.reach.asked.lock().clone();
    let successions = Request::Shard(ledger().id(), Call::Successions(0));
    let on: Vec<_> = asked
        .into_iter()
        .filter(|(_, request)| *request == successions)
        .map(|(id, _)| id.get())
        .collect();
    assert_eq!(on, [1, 2, 3, 4], "each member, as none told");
}

#[test]
fn a_crash_fault_tolerant_shard_is_read_from_its_leader() {
    let nodes = Nodes::new(&[(1, Node::Leads), (2, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1, 2]);
    assert!(client.learn().now_or_never().unwrap(), "learned");
    assert!(
        client
            .call(ShardId::FIRST, read())
            .now_or_never()
            .flatten()
            .is_some(),
        "read"
    );
    assert_eq!(client.reach.calls(), [1], "the leader alone");
}

#[test]
fn transaction_ids_carry_the_origin() {
    let client = client(Nodes::new(&[], registry(&[])), &[]);
    let origin = 7_u128 << 64;
    assert_eq!(client.next_txn(), TxnId::new(origin | 1), "first");
    assert_eq!(client.next_txn(), TxnId::new(origin | 2), "second");
    assert_eq!(client.now(), Deadline::new(10), "the runtime's clock");
}

/// `registry`, in which `judges` run a judge.
fn judging(registry: &Registry, judges: &[u8]) -> Registry {
    let mut out = Vec::new();
    registry.encode(&mut out).unwrap();
    let at = out.len().saturating_sub(4);
    out.truncate(at);
    out.extend_from_slice(&u32::try_from(judges.len()).unwrap().to_le_bytes());
    for judge in judges {
        out.extend_from_slice(&u64::from(*judge).to_le_bytes());
        out.extend_from_slice(&[*judge; 32]);
    }
    Registry::decode(&mut Reader::new(&out)).unwrap()
}

#[test]
fn a_client_asks_the_judges_in_turn_until_one_answers() {
    let placed = vec![crate::Placed::new(0, 9)];
    let nodes = Nodes::new(
        &[
            (1, Node::Down),
            (2, Node::says(Reply::Failed("loading".to_owned()))),
            (3, Node::says(Reply::Judged(placed.clone()))),
        ],
        judging(&registry(&halves()), &[1, 2, 3]),
    );
    let client = client(nodes, &[1, 2, 3]);
    let judging = crate::Judging::new("tea?", vec!["green".to_owned()]);
    assert_eq!(
        client.judge(&judging).now_or_never().unwrap(),
        None,
        "no judge known before the client learns them"
    );
    assert!(client.learn().now_or_never().unwrap());
    assert_eq!(
        client.judge(&judging).now_or_never().unwrap(),
        Some(placed.clone())
    );
    assert_eq!(
        client.judge(&judging).now_or_never().unwrap(),
        Some(placed),
        "the next starts one judge on"
    );
    let judges: Vec<u64> = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Judge(_)))
        .map(|(id, _)| id.get())
        .collect();
    // The search before the client knew the judges took the first turn,
    // so the next start at node 2, and the last at node 3.
    assert_eq!(judges, [2, 3, 3], "each in turn, from one on");
}

#[test]
fn a_client_knows_the_version_and_fuel_of_each_app_installed() {
    let digest = Digest::component(b"shop 1");
    let fuel = Fuel::new(7);
    let registry = laid_with(
        &halves(),
        (&[1, 2, 3], &[]),
        &[],
        &[],
        Some(("shop", digest, fuel)),
    );
    let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
    assert!(client.learn().now_or_never().unwrap());
    let shop: AppName = "shop".parse().unwrap();
    assert_eq!(
        client.installed(NamespaceId::DEFAULT, &shop),
        Some((digest, fuel))
    );
    let other: AppName = "other".parse().unwrap();
    assert_eq!(
        client.installed(NamespaceId::DEFAULT, &other),
        None,
        "not installed"
    );
    assert_eq!(
        client.installed(NamespaceId::new(77), &shop),
        None,
        "unknown namespace"
    );
    let shared = std::sync::Arc::new(client);
    assert_eq!(
        <std::sync::Arc<_> as crate::shards::Shards>::installed(
            &shared,
            NamespaceId::DEFAULT,
            &shop
        ),
        Some((digest, fuel)),
        "shared, as the HTTP entry holds it"
    );
}

#[test]
fn a_client_knows_how_each_namespace_is_searchable() {
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert!(client.learn().now_or_never().unwrap());
    assert_eq!(
        client.searchable(NamespaceId::DEFAULT),
        Some(oleaph_storage::Searchable::Not),
        "known, and not declared"
    );
    assert_eq!(client.searchable(NamespaceId::new(77)), None, "unknown");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_whose_writes_do_not_settle_hands_them_on_only_as_its_budget_lets_it() {
    let client = signing(&[
        (1, Node::Stalls),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    // A client whose writes have long not settled spent its budget.
    while client.hands.spend() {}
    let unsettled = agreed(&client, write());
    assert_eq!(unsettled, None, "no member more takes it: {unsettled:?}");
    let handed = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .count();
    assert_eq!(handed, 1, "the one it went to first");
    // Writes that settle earn it hands again.
    for _ in 0..10 {
        client.hands.earn();
    }
    let applied = agreed(&client, write());
    assert!(matches!(applied, Some(Reply::Applied(_))), "{applied:?}");
}

#[test]
fn a_call_waits_until_its_shard_is_told_of_what_it_reads() {
    let left = halves()[0].id();
    let client = client(Nodes::new(&[], registry(&halves())), &[1]);
    let changed = std::sync::Arc::new(Changed::from_iter([b"a".to_vec()]));
    let owed = client.untold().unwrap().owe(left, &changed).unwrap();
    let read = |shard, key: &[u8]| Box::pin(client.call(shard, Call::Latest(vec![key.to_vec()])));
    let mut waiting = read(left, b"a");
    assert!(waiting.as_mut().now_or_never().is_none(), "it waits");
    assert!(read(left, b"b").now_or_never().is_some(), "another key");
    assert!(
        read(halves()[1].id(), b"a").now_or_never().is_some(),
        "another shard"
    );
    drop(owed);
    assert!(waiting.now_or_never().is_some(), "told");
}

#[test]
fn a_client_runs_apart_what_its_runtime_does() {
    let client = client(Nodes::new(&[], registry(&halves())), &[1]);
    assert!(
        client.untold().unwrap().apart(Box::pin(async {})).is_err(),
        "this one, nothing"
    );
}
