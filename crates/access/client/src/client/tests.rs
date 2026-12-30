use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_codec::{Reader, put_addr, put_bytes};
use oleaph_consensus::{FastId, NodeId, Peer};
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_meta::{Assurance, Gateway, Mix, Placement, Registry, Space, SpaceName};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
#[cfg(feature = "bft")]
use oleaph_storage::{Abort, Barred, Draft, Outcome, Prepare, Primary, Settling, Unreadable};
use oleaph_storage::{
    Access, Allowance, AppName, Bodies, Command, Deadline, Digest, Editions, End, Fuel, Heap,
    ReadFuel, Span, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use super::Unresolved;
use super::{Client, ROUTE_TRIES, Time};
#[cfg(feature = "bft")]
use crate::remote::Progress;
use crate::remote::{Call, Query, Reply, Request};
use crate::shards::limits::{ASK_TIMEOUT, CALL_TIMEOUT, RUN_TIMEOUT, once, whole};
use crate::shards::reach::{Mismatch, Reach, Unheard};
use crate::shards::untold::Changed;
use crate::shards::{Ended, Shards as _, Witnesses};

/// Of the writes a client signs and hands to a committee.
mod kept;
#[cfg(feature = "bft")]
mod signed;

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
        Shard::new(SpaceId::DEFAULT, ShardId::FIRST, left, Epoch::new(1)),
        Shard::new(SpaceId::DEFAULT, ShardId::new(2), right, Epoch::new(1)),
    ]
}

/// A registry that places each of `shards` on nodes 1, 2 and 3.
fn registry(shards: &[Shard]) -> Registry {
    named(shards, &[], &[])
}

/// A registry that places each of `shards` on nodes 1, 2 and 3, and
/// records `spaces` besides the default, and the leave `mixes`
/// gives.
fn named(shards: &[Shard], spaces: &[(SpaceName, Space)], mixes: &[Mix]) -> Registry {
    placed(shards, &[1, 2, 3], spaces, mixes)
}

/// The Byzantine fault tolerant space `ledger`, whose one shard
/// [`ledger`] the committee of `members` keeps.
fn chartered(members: &[u8]) -> Registry {
    let space = Space::new(ledger().space(), Assurance::Bft);
    placed(
        &[ledger()],
        members,
        &[("ledger".parse().unwrap(), space)],
        &[],
    )
}

fn ledger() -> Shard {
    Shard::whole(SpaceId::new(2), ShardId::new(5))
}

/// A registry that places each of `shards` on `nodes`, as [`named`]
/// does.
pub(super) fn placed(
    shards: &[Shard],
    nodes: &[u8],
    spaces: &[(SpaceName, Space)],
    mixes: &[Mix],
) -> Registry {
    laid(shards, nodes, spaces, mixes, &[])
}

/// A registry as [`placed`] gives, whose spaces `fast` take
/// writes on the fast path.
/// Where node 1 serves Redis clients in a registry [`laid`] gives.
const REDIS: ([u8; 4], u16) = ([127, 0, 0, 1], 6379);

fn laid(
    shards: &[Shard],
    nodes: &[u8],
    spaces: &[(SpaceName, Space)],
    mixes: &[Mix],
    fast: &[SpaceId],
) -> Registry {
    laid_with(shards, (nodes, spaces), mixes, fast, None)
}

/// A registry as [`laid`] gives, where the default space has the
/// app `installed` names, at its digest, and lets a call use that much.
fn laid_with(
    shards: &[Shard],
    (nodes, spaces): (&[u8], &[(SpaceName, Space)]),
    mixes: &[Mix],
    fast: &[SpaceId],
    installed: Option<(&str, Digest, Allowance)>,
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
    out.extend_from_slice(&u32::try_from(spaces.len()).unwrap().to_le_bytes());
    for (name, space) in spaces {
        put_bytes(&mut out, name.as_str().as_bytes()).unwrap();
        let mut encoded = Vec::new();
        space.encode(&mut encoded).unwrap();
        put_bytes(&mut out, &encoded).unwrap();
    }
    out.extend_from_slice(&u32::try_from(mixes.len()).unwrap().to_le_bytes());
    for mix in mixes {
        let (low, high) = mix.spaces();
        out.extend_from_slice(&low.get().to_le_bytes());
        out.extend_from_slice(&high.get().to_le_bytes());
    }
    out.extend_from_slice(&u32::try_from(fast.len()).unwrap().to_le_bytes());
    for id in fast {
        out.extend_from_slice(&id.get().to_le_bytes());
        out.push(3);
    }
    // No space signs its logs.
    out.extend_from_slice(&0_u32.to_le_bytes());
    // No space but the default has apps or lets a call use other than
    // the default, and none lets only apps write, lets an app call out, is indexed for
    // search, grants an app keys outside its area, records what an app spent,
    // or shows a pull request. No app ever changed.
    if let Some((app, digest, allowance)) = installed {
        let default = SpaceId::DEFAULT.get().to_le_bytes();
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        out.extend_from_slice(&1_u32.to_le_bytes());
        put_bytes(&mut out, app.as_bytes()).unwrap();
        Editions::new(digest).encode(&mut out);
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        out.extend_from_slice(&allowance.fuel().get().to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        put_bytes(&mut out, allowance.read_fuel().to_string().as_bytes()).unwrap();
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        put_bytes(&mut out, allowance.heap().to_string().as_bytes()).unwrap();
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&default);
        put_bytes(&mut out, allowance.bodies().to_string().as_bytes()).unwrap();
        out.extend_from_slice(&[0; 40]);
    } else {
        out.extend_from_slice(&[0; 64]);
    }
    // Node 1 serves Redis clients.
    out.extend_from_slice(&1_u32.to_le_bytes());
    out.extend_from_slice(&1_u64.to_le_bytes());
    put_addr(&mut out, REDIS.into());
    // No node runs a judge, none keeps pieces of chunks, there was
    // never a layout of any, and no node is away.
    out.extend_from_slice(&[0; 22]);
    Registry::decode(&mut Reader::new(&out)).unwrap()
}

/// What a node does with a request.
#[derive(Debug, Clone)]
enum Node {
    /// It cannot be reached.
    Down,
    /// It gets a request, and its answer is lost.
    Loses,
    /// Is there, and does not talk to the client.
    Turns(Mismatch),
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
    /// It cannot be reached until it was asked this often. Once it is handed
    /// an ingress then, it passes that on, and all settle it at version 5.
    #[cfg(feature = "bft")]
    Boots(u32),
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
    /// What `node` of `nodes` answers, asked `request`, if it
    /// [boots](Self::Boots): how its committee changed it tells at all
    /// times.
    #[cfg(feature = "bft")]
    fn boots(
        nodes: &mut BTreeMap<NodeId, Self>,
        node: NodeId,
        request: &Request,
    ) -> Option<io::Result<Reply>> {
        let Some(Self::Boots(left)) = nodes.get_mut(&node) else {
            return None;
        };
        if matches!(request, Request::Shard(_, Call::Successions(_))) {
            return None;
        }
        if let Some(less) = left.checked_sub(1) {
            *left = less;
            return Some(Err(io::ErrorKind::NotConnected.into()));
        }
        if matches!(request, Request::Map) {
            return None;
        }
        if matches!(request, Request::Shard(_, Call::Submit(_))) {
            let settles = Self::Settles(Outcome::Committed(Version::new(5)));
            for each in nodes.values_mut() {
                *each = settles.clone();
            }
        }
        Some(Ok(Reply::Status(crate::Status::Pending)))
    }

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
    /// When, by their clocks, the members of [`committee`]'s say that
    /// they sit in its epoch.
    #[cfg(feature = "bft")]
    sit: Mutex<oleaph_bft::Time>,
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
            #[cfg(feature = "bft")]
            sit: Mutex::new(oleaph_bft::Time::ZERO),
        }
    }

    /// What `node` answers that is asked what came after the first epoch:
    /// nothing, and that it sits there.
    #[cfg(feature = "bft")]
    fn sits(&self, node: NodeId) -> io::Result<Reply> {
        use crate::proved::fixture::{DOMAIN, key};
        let key = key(u8::try_from(node.get()).map_err(io::Error::other)?);
        let word = oleaph_bft::Presence::sign(&key, DOMAIN, *self.sit.lock());
        let onward = oleaph_bft::Onward::new(Vec::new(), Some(word));
        Ok(Reply::Successions(onward.encode()?))
    }

    /// The nodes asked, in order, how the shard went on.
    #[cfg(feature = "bft")]
    fn checked(&self) -> Vec<u64> {
        self.asked
            .lock()
            .iter()
            .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Successions(_))))
            .map(|(id, _)| id.get())
            .collect()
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
        #[cfg(feature = "bft")]
        let booting = Node::boots(&mut self.behaviour.lock(), node, request);
        #[cfg(feature = "bft")]
        if let Some(answer) = booting {
            return answer;
        }
        let behaviour = self.behaviour.lock().get(&node).cloned();
        match (behaviour.unwrap_or(Node::Down), request) {
            (Node::Down, _) => Err(io::ErrorKind::NotConnected.into()),
            (Node::Loses, _) => Err(io::Error::other("lost")),
            (Node::Turns(why), _) => Err(io::Error::new(io::ErrorKind::NotConnected, why)),
            #[cfg(feature = "bft")]
            (Node::Hangs, Request::Shard(..)) => std::future::pending().await,
            #[cfg(feature = "bft")]
            (_, Request::Shard(_, Call::Successions(_))) => self.sits(node),
            (_, Request::Map) => Ok(Reply::Map {
                registry: Box::new(self.registry.clone()),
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
            (Node::Boots(_), _) => Err(io::ErrorKind::NotConnected.into()),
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
            (
                Node::Proves(proof),
                Request::Shard(_, Call::Certified(_) | Call::Txn(..) | Call::Mails(..)),
            ) => Ok(Reply::Certified(proof)),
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
pub(super) struct Stopped {
    pauses: Mutex<u32>,
    moved: Mutex<u64>,
    /// Waits longer than this last for good, if a test says so.
    longest: Mutex<Option<Duration>>,
    /// How many waits ended in vain.
    vain: Mutex<u32>,
}

#[cfg(feature = "bft")]
impl Stopped {
    /// How many times someone paused.
    pub(super) fn paused(&self) -> u32 {
        *self.pauses.lock()
    }

    /// Moves the clock on by `length`.
    fn move_on(&self, length: Duration) {
        let mut moved = self.moved.lock();
        *moved = moved
            .checked_add(u64::try_from(length.as_millis()).unwrap())
            .unwrap();
    }
}

/// More waits than any test here makes in vain.
const MOST_VAIN: u32 = 10_000;

impl Time for Stopped {
    fn now(&self) -> Deadline {
        Deadline::from_millis(self.moved.lock().checked_add(10).unwrap())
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
        if done.is_none() {
            let vain = {
                let mut vain = self.vain.lock();
                *vain = vain.checked_add(1).unwrap();
                *vain
            };
            // One who waits over and over fails its test instead of hanging it.
            if vain > MOST_VAIN {
                std::future::pending::<()>().await;
            }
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
fn a_client_routes_each_space_by_its_own_shards() {
    let payments: SpaceName = "payments".parse().unwrap();
    let id = SpaceId::new(1);
    let space = (payments.clone(), Space::new(id, Assurance::Cft));
    let own = Shard::whole(id, ShardId::new(3));
    let mut shards = halves().to_vec();
    shards.push(own.clone());
    let ledger = SpaceId::new(2);
    let chartered = (
        "ledger".parse().unwrap(),
        Space::new(ledger, Assurance::Bft),
    );
    let mix = Mix::new(ledger, SpaceId::DEFAULT).unwrap();
    let registry = named(&shards, &[chartered, space], &[mix]);
    let nodes = Nodes::new(&[(1, Node::Leads)], registry);
    let client = client(nodes, &[1]);
    assert_eq!(client.space(&payments), None, "not learned yet");
    assert_eq!(client.mixed(SpaceId::DEFAULT, ledger), None, "no leave yet");
    assert_eq!(client.locate(id, b"a"), None, "no shards known");
    assert_eq!(client.partitions(id), [], "nor partitions");
    assert!(client.gateways().is_empty(), "no gateways yet");
    assert!(client.learn().now_or_never().unwrap(), "learned");
    assert_eq!(
        client.gateways(),
        [Gateway::new(node(1), REDIS.into())],
        "where node 1 serves Redis clients"
    );
    assert_eq!(client.space(&payments), Some(id), "by name");
    let default = SpaceName::default_name();
    assert_eq!(client.space(&default), Some(SpaceId::DEFAULT), "default");
    assert_eq!(client.locate(id, b"a"), Some(own.id()), "its own shard");
    assert_eq!(client.located(id, b"a"), Some(own.clone()), "whole");
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"a"),
        Some(ShardId::FIRST),
        "the same key elsewhere"
    );
    assert_eq!(
        client.partitions(id),
        [(oleaph_graph::Vgp::FIRST..=oleaph_graph::Vgp::LAST, own.id())],
        "every partition of its own shard"
    );
    assert_eq!(client.shards(), shards, "every shard, by space");
    assert_eq!(client.assurance(id), Some(Assurance::Cft), "cft");
    assert_eq!(client.assurance(ledger), Some(Assurance::Bft), "bft");
    assert_eq!(client.assurance(SpaceId::new(9)), None, "unknown");
    assert!(client.mixed(ledger, SpaceId::DEFAULT).is_some(), "leave");
    assert_eq!(client.mixed(ledger, id), None, "no leave");
    assert_eq!(client.mixed(ledger, ledger), None, "not with itself");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_names_only_what_a_committee_keeps() {
    let [payments, ledger, other] = [1, 2, 3].map(SpaceId::new);
    let kept = |name: &str, id, by| (name.parse().unwrap(), Space::new(id, by));
    let spaces = [
        kept("ledger", ledger, Assurance::Bft),
        kept("other", other, Assurance::Bft),
        kept("payments", payments, Assurance::Cft),
    ];
    let registry = named(&halves(), &spaces, &[]);
    let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
    assert_eq!(client.name_of(ledger), None, "not learned yet");
    assert!(client.learn().now_or_never().unwrap(), "learned");
    let named = |space| client.name_of(space).map(|name| name.to_string());
    assert_eq!(
        named(ledger).as_deref(),
        Some("ledger"),
        "the one asked for"
    );
    assert_eq!(named(other).as_deref(), Some("other"), "and the other");
    assert_eq!(named(payments), None, "no committee keeps it");
    assert_eq!(named(SpaceId::new(9)), None, "unknown");
}

#[test]
fn a_client_writes_on_the_fast_path_where_the_space_says_so() {
    let quick = SpaceId::new(1);
    let slow = SpaceId::new(2);
    let fast = Shard::whole(quick, ShardId::new(3));
    let plain = Shard::whole(slow, ShardId::new(4));
    let bft = Shard::whole(SpaceId::new(4), ShardId::new(5));
    let spaces = [
        ("quick".parse().unwrap(), Space::new(quick, Assurance::Cft)),
        ("slow".parse().unwrap(), Space::new(slow, Assurance::Cft)),
    ];
    let registry = laid(
        &[fast.clone(), plain.clone()],
        &[1, 2, 3],
        &spaces,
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
    assert_eq!(client.holders(plain.id()), Some(all), "who keeps it");
    assert!(client.fast(bft.id()).is_none(), "unknown");
    let asked = client.ask_one(node(2), Request::Shard(fast.id(), Call::Begin));
    assert_eq!(asked.now_or_never().flatten(), Some(reply), "that node");
    let down = client.ask_one(node(3), Request::Shard(fast.id(), Call::Begin));
    assert_eq!(down.now_or_never().flatten(), None, "down");
}

#[test]
fn a_client_names_the_writes_it_gave_up_on_until_one_after_applied() {
    let quick = SpaceId::new(1);
    let fast = Shard::whole(quick, ShardId::new(3));
    let space = ("quick".parse().unwrap(), Space::new(quick, Assurance::Cft));
    let registry = laid(
        std::slice::from_ref(&fast),
        &[1, 2, 3],
        &[space],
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
    for _ in 0..FastId::WINDOW - 2 {
        drop(client.fast(fast.id()));
    }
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
        client.locate(SpaceId::DEFAULT, b"z"),
        Some(ShardId::FIRST),
        "one shard at first"
    );
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
    let shards = client.refresh().now_or_never().unwrap();
    assert_eq!(shards, halves(), "both halves");
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"a"),
        Some(ShardId::FIRST),
        "left"
    );
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"z"),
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
fn a_client_learns_the_shards_of_a_space_from_its_region() {
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
    let of = |space| client.refresh_of(space).now_or_never().unwrap();
    assert_eq!(of(SpaceId::DEFAULT), Some(halves().to_vec()), "both halves");
    assert_eq!(of(SpaceId::new(9)), None, "none of the others");
}

#[test]
fn a_client_keeps_its_map_when_no_node_answers() {
    let nodes = Nodes::new(&[(1, Node::Down)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert!(!client.learn().now_or_never().unwrap(), "no map");
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
}

#[test]
fn a_client_tells_why_no_node_answered() {
    let learned = |behaviour: &[(u8, Node)], entry: &[u8]| {
        let client = client(Nodes::new(behaviour, registry(&halves())), entry);
        client.try_learn().now_or_never().unwrap()
    };
    let down = learned(&[(1, Node::Down), (2, Node::Loses)], &[1, 2]);
    assert_eq!(down, Err(Unheard::Silent), "none is there");
    let turned = [
        (1, Node::Down),
        (2, Node::Turns(Mismatch::Stranger)),
        (3, Node::Turns(Mismatch::Release)),
    ];
    let mismatched = Unheard::Mismatched {
        node: NodeId::new(2),
        peer: peers(&[2])[&NodeId::new(2)].clone(),
        why: Mismatch::Stranger,
    };
    assert_eq!(learned(&turned, &[1, 2, 3]), Err(mismatched), "the first");
    let another = [(1, Node::Turns(Mismatch::Release)), (2, Node::Leads)];
    assert_eq!(learned(&another, &[1, 2]), Ok(()), "another answers");
}

#[test]
fn a_client_that_enters_asks_again_while_no_node_answers() {
    let entered = |node: Node| {
        let client = client(Nodes::new(&[(1, node)], registry(&halves())), &[1]);
        let told = client.learn_patiently().now_or_never().unwrap();
        (told, client.reach.asked.lock().len())
    };
    assert_eq!(entered(Node::Leads), (Ok(()), 1), "at once");
    assert_eq!(entered(Node::Down), (Err(Unheard::Silent), 21), "a while");
    let (told, asked) = entered(Node::Turns(Mismatch::Release));
    assert!(matches!(told, Err(Unheard::Mismatched { .. })), "{told:?}");
    assert_eq!(asked, 1, "it never will");
    #[cfg(feature = "bft")]
    assert_eq!(entered(Node::Boots(3)), (Ok(()), 4), "once it is up");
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
    let notes = Space::new(SpaceId::new(3), Assurance::Cft);
    let names = [("notes".parse().unwrap(), notes)];
    let up = named(&[Shard::first()], &names, &[]);
    let learned = client(Nodes::new(&[(1, Node::Leads)], up), &[1]);
    let resolve = |client: &Client<Nodes, Stopped>, name: &str| {
        let name = name.parse().unwrap();
        client.resolve(&name).now_or_never().unwrap()
    };
    let made_since = resolve(&learned, "notes");
    assert_eq!(made_since, Ok(SpaceId::new(3)), "made since it looked");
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
fn nodes_that_do_not_answer_are_not_waited_for_each_round() {
    let nodes = Nodes::new(
        &[
            (1, Node::Down),
            (2, Node::Loses),
            (3, Node::Follows(None)),
            (4, Node::Follows(None)),
        ],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2, 3, 4]);
    assert_eq!(begin(&client, ShardId::FIRST), None, "nobody leads");
    let calls = client.reach.calls();
    assert!(calls.starts_with(&[1, 2, 3, 4, 3, 4, 1]), "{calls:?}");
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
        client.locate(SpaceId::DEFAULT, b"z"),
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
        crate::proved::fixture::vouchers(),
        peers(&[1, 2, 3, 4]),
    );
    let at = (ledger().space(), ledger().id());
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
    assert_eq!(client.space(&name), Some(ledger().space()), "by name");
    assert!(client.unanchored(&name), "with no charter");
    assert_eq!(client.usable(&name), None, "nor used");
    let default = SpaceName::default_name();
    assert!(!client.unanchored(&default), "a crash fault tolerant one");
    assert_eq!(client.usable(&default), Some(SpaceId::DEFAULT));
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
fn a_client_with_a_charter_believes_no_region_meta_about_its_space() {
    let name: SpaceName = "ledger".parse().unwrap();
    let elsewhere = Shard::whole(ledger().space(), ShardId::new(6));
    let renumbered = Shard::whole(SpaceId::new(3), ShardId::new(7));
    let cft = |shard: &Shard| Space::new(shard.space(), Assurance::Cft);
    let region = |shard: &Shard, space| {
        placed(
            std::slice::from_ref(shard),
            &[6, 7, 8, 9],
            &[(name.clone(), space)],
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
        assert_eq!(client.space(&name), Some(ledger().space()), "{told}");
        assert!(!client.unanchored(&name), "{told}");
        assert_eq!(
            client.assurance(ledger().space()),
            Some(Assurance::Bft),
            "{told}"
        );
        assert_eq!(
            client.locate(ledger().space(), b"a"),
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
    let windows = vec![Span::FULL.into()];
    let taken = client
        .listed(
            ledger().id(),
            members(),
            (windows.clone(), Deadline::ZERO),
            |_| true,
        )
        .now_or_never()
        .unwrap();
    assert_eq!(taken, Some(empty), "the last member's");
    assert_eq!(client.reach.calls(), [1, 2, 3, 4], "each in turn");
    let refused = client
        .listed(ledger().id(), members(), (windows, Deadline::ZERO), |_| {
            false
        })
        .now_or_never()
        .unwrap();
    assert_eq!(refused, None, "none the shard would take");
}

//= docs/apps.md#byzantine-fault-tolerant-spaces
//# it is answered once `f + 1` members give the same answer at the same
//# version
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
fn what_a_node_does_not_take_goes_to_the_others_in_turn_and_only_meanwhile() {
    let mut nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(value(1)))).collect();
    nodes[0].1 = Node::says(Reply::NoReplica);
    let client = committee(&nodes).beside(NodeId::new(1));
    let asked = || {
        let before = client.reach.calls().len();
        assert_eq!(agreed(&client, write()), Some(value(1)));
        client.reach.calls().split_off(before)
    };
    let behind: Vec<_> = (0..4).map(|_| asked()).collect();
    assert_eq!(behind, [[1, 2], [1, 3], [1, 4], [1, 2]]);
    let caught_up = Node::says(value(1));
    let _behind = client
        .reach
        .behaviour
        .lock()
        .insert(NodeId::new(1), caught_up);
    assert_eq!(asked(), [1], "it takes them again");
    // One no write waits for is asked whether it is back.
    client.absent.missed(NodeId::new(3), client.time.now());
    client.time.move_on(Duration::from_secs(3));
    assert_eq!(asked(), [3, 1]);
    assert!(!client.absent.away(NodeId::new(3), client.time.now()));
}

#[cfg(feature = "bft")]
#[test]
fn a_write_from_no_member_goes_to_the_members_in_turn() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(value(1)))).collect();
    let client = committee(&nodes);
    for _ in 0..5 {
        assert_eq!(agreed(&client, write()), Some(value(1)));
    }
    assert_eq!(client.reach.calls(), [1, 2, 3, 4, 1]);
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
fn a_client_that_asks_a_quorum_whether_it_sits_waits_for_no_member_that_went_away() {
    let client = committee(&[
        (1, Node::says(value(1))),
        (2, Node::Hangs),
        (3, Node::says(value(1))),
        (4, Node::says(value(1))),
    ]);
    assert_eq!(agreed(&client, read()), Some(value(1)));
    assert_eq!(client.reach.checked(), [1, 2, 3, 4], "the last beside it");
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
    let is_away = |id| client.absent.away(NodeId::new(id), client.time.now());
    assert_eq!([1, 2, 3].map(is_away), [false, true, false]);
}

//= docs/apps.md#let-one-node-answer-reads
//# what a node tells of is at most 20 seconds behind what the committee vouches
//# for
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
    client.provers.lock().saw(ledger().id(), &wrote(4));
    assert_eq!(applied(&client), newest, "with this client's writes");
    client.provers.lock().saw(ledger().id(), &wrote(5));
    assert_eq!(applied(&client), None, "without its last");
    // The fixture's state was attested after 1,000 s.
    let stale = committee(&nodes).beside(NodeId::new(2));
    stale.time.move_on(Duration::from_secs(1_021));
    assert_eq!(applied(&stale), None, "the others may be further on");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_in_a_node_has_that_node_alone_answer_a_query() {
    let done = Reply::Applied(Outcome::Committed(Version::new(4)));
    let query = Call::Query(Box::new(
        Query::new(
            Version::new(4),
            Deadline::ZERO,
            crate::fixture::call("get", &["a"]).with_access(Access::Read),
        )
        .unwrap(),
    ));
    let shard = ledger().id();
    let alone = |client: &Client<Nodes, Stopped>| {
        let reply = ready(client.alone(shard, &query)).flatten();
        (reply, client.reach.calls())
    };
    let nodes = |second: Reply| {
        let said = |id| {
            Node::says(if id == 2 {
                second.clone()
            } else {
                done.clone()
            })
        };
        committee(&(1..=4).map(|id| (id, said(id))).collect::<Vec<_>>())
    };
    let client = nodes(done.clone()).beside(NodeId::new(2));
    assert_eq!(alone(&client), (Some(done.clone()), vec![2]));
    assert_eq!(alone(&nodes(done.clone())), (None, vec![]), "in no node");
    let elsewhere = nodes(done.clone()).beside(NodeId::new(5));
    assert_eq!(alone(&elsewhere), (None, vec![]), "it keeps no replica");
    let barred = Outcome::Aborted(Abort::Barred(Barred::Unallowed));
    let left = nodes(Reply::Applied(barred)).beside(NodeId::new(2));
    assert_eq!(alone(&left), (None, vec![2]), "the space may have moved");
    let unable = nodes(Reply::NoReplica).beside(NodeId::new(2));
    assert_eq!(alone(&unable), (None, vec![2]), "it cannot say");
}

#[cfg(feature = "bft")]
#[test]
fn what_a_node_showed_once_stands_for_as_long_as_it_would_do_again() {
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::Proves(proof()))).collect();
    let client = committee(&nodes).beside(NodeId::new(2));
    let shard = ledger().id();
    let asked = || {
        let before = client.reach.calls().len();
        let told = ready(client.applied(shard)).flatten().is_some();
        (told, client.reach.calls().split_off(before).len())
    };
    assert_eq!(asked(), (true, 2), "for a proof, and for the newest");
    assert_eq!(asked(), (true, 1), "for the newest");
    // The fixture's state was attested after 1,000 s.
    client.time.move_on(Duration::from_secs(1_021));
    assert!(!client.keeps_up(shard));
    let (told, _asked) = asked();
    assert!(!told, "the others may be further on");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_reads_nothing_older_than_it_saw() {
    let latest = |at| Reply::Values(Version::new(at), vec![None]);
    let newest = || Call::Latest(vec![b"k".to_vec()]);
    let nodes: Vec<_> = (1..=4).map(|id| (id, Node::says(latest(5)))).collect();
    let client = committee(&nodes);
    assert_eq!(agreed(&client, newest()), Some(latest(5)));
    client.provers.lock().saw(ledger().id(), &latest(6));
    assert_eq!(agreed(&client, newest()), None, "all behind");
}

//= docs/bft.md#the-registry
//# It checks each record it reads by one member's proof, or by `f + 1` members
//# that agree.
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
fn a_member_whose_answer_was_lost_is_asked_a_few_times_more() {
    let begun = Node::says(Reply::Begun {
        shard: ledger(),
        at: Version::new(4),
    });
    let client = committee(&[1, 2, 3, 4].map(|id| (id, begun.clone())));
    assert!(agreed(&client, Call::Begin).is_some(), "all up");
    client.reach.asked.lock().clear();
    for id in [1, 2] {
        let _up = client.reach.behaviour.lock().insert(node(id), Node::Down);
    }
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
        [1, 1, 1, 1, 2, 2, 2, 2, 3, 4],
        "each lost answer asked for again"
    );
}

//= docs/apps.md#byzantine-fault-tolerant-spaces
//# it is answered once `f + 1` members give the same answer at the same
//# version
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
fn write() -> Call {
    Call::Propose(Command::Kv(WriteBatch::new().put("k", "v")))
}

/// A proof of what the fixture's ledger of [`ledger`] holds at `a`.
#[cfg(feature = "bft")]
fn proof() -> Vec<u8> {
    use crate::proved::fixture::{ATTESTED, certified, encoded};
    let key = Span::new("a", End::Before(b"a\0".to_vec())).unwrap();
    let kept = crate::proved::fixture::ledger(ledger());
    encoded(&certified(
        &kept,
        &oleaph_bft::Claim::Keys(key.into()),
        ATTESTED,
    ))
}

#[cfg(feature = "bft")]
fn get_a() -> Call {
    Call::Get {
        at: Version::new(3),
        key: b"a".to_vec(),
    }
}

//= docs/bft.md#the-registry
//# It checks each record it reads by one member's proof, or by `f + 1` members
//# that agree.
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

#[cfg(feature = "bft")]
#[test]
fn no_proof_is_asked_of_a_member_that_went_away() {
    let proves = Node::Proves(proof());
    let client = committee(&[
        (1, proves.clone()),
        (2, proves.clone()),
        (3, proves.clone()),
        (4, proves),
    ]);
    let now = client.time.now();
    client.absent.missed(node(1), now);
    client.absent.missed(node(3), now);
    client.time.move_on(Duration::from_secs(3));
    let three = Some(Reply::Value(Some(b"3".to_vec())));
    assert_eq!(agreed(&client, get_a()), three, "proved");
    assert_eq!(client.reach.calls(), [2], "by the first that is there");
    let present = client
        .absent
        .present(&(1..=4).map(node).collect(), client.time.now());
    assert_eq!(present, [node(2), node(4)].into());
    let shard = ledger().id();
    client.provers.lock().pass(shard, &present, node(2));
    assert_eq!(agreed(&client, get_a()), three, "proved");
    assert_eq!(client.reach.calls(), [2, 4], "and the next that is");
    for id in [2, 4].map(node) {
        client.absent.missed(id, client.time.now());
    }
    client.time.move_on(Duration::from_secs(3));
    assert_eq!(agreed(&client, get_a()), three, "with all of them away");
    assert_eq!(client.reach.calls(), [2, 4, 4], "as if none were");
}

/// What one member keeps to itself, another tells: the client asks as many
/// at once as hold one that is honest.
//= docs/daemons.md#requests-from-a-bft-space
//# No single node of the `bft`
//# space is believed: a request counts only with its committee's proof.
#[cfg(feature = "bft")]
#[test]
fn mails_are_shown_by_one_member_whatever_another_says() {
    use crate::proved::fixture::{ATTESTED, certified, encoded, ledger_after};
    use oleaph_storage::{DaemonName, Install, OutcallId};
    let sent = [
        Command::Install(Install::App {
            app: crate::fixture::shop(),
            body: b"procedures".to_vec(),
        }),
        Command::Call(crate::fixture::call("mail", &["bot"])),
    ];
    let bot: DaemonName = "bot".parse().unwrap();
    let claim = oleaph_bft::Claim::Mails(bot.clone(), None);
    let shows = |kept| Node::Proves(encoded(&certified(&kept, &claim, ATTESTED)));
    let (none, one) = (ledger_after(ledger(), None), ledger_after(ledger(), sent));
    let client = committee(&[
        (1, shows(none)),
        (2, shows(one.clone())),
        (3, shows(one)),
        (4, Node::says(Reply::Uncertified)),
    ]);
    let mails = |after| {
        let shard = ledger().id();
        let mails = client.mails(shard, &bot, after).now_or_never().unwrap();
        let ids: Vec<OutcallId> = mails.into_iter().map(|(id, _)| id).collect();
        (ids, client.reach.calls())
    };
    let id = OutcallId::new(Version::new(5), 0);
    assert_eq!(
        mails(None),
        (vec![id], vec![1, 2]),
        "whatever the first says"
    );
    assert_eq!(mails(None), (vec![id], vec![1, 2, 2]), "others in turn");
    let (past, _) = mails(Some(id));
    assert_eq!(past, [], "a proof of other mails");
    client.reach.behaviour.lock().clear();
    assert_eq!(mails(None).0, []);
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
    let space = ledger().space();
    let (primary, part) = (Primary::new(space, "d"), draft.into_part(space));
    let prepare = Prepare::alone(id, primary, Deadline::from_millis(1_000), part).unwrap();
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
    let standing = oleaph_meta::global::Standing::new(vouchers(), peers);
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
    let claim =
        oleaph_bft::Claim::Keys(Span::new("a", End::Before(b"a\0".to_vec())).unwrap().into());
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
    let asked = client.reach.checked();
    assert_eq!(asked, [1, 2, 3, 1, 2, 3], "before the read, and again");
}

#[cfg(feature = "bft")]
#[test]
fn a_client_asks_a_quorum_whether_it_sits_still_now_and_then() {
    let says = || Node::says(value(1));
    let client = committee(&[(1, says()), (2, says()), (3, says()), (4, says())]);
    for _ in 0..3 {
        assert_eq!(agreed(&client, read()), Some(value(1)), "agreed");
    }
    assert_eq!(client.reach.checked(), [1, 2, 3], "once");
    // The clock's millisecond is a microsecond of the client's.
    client.time.move_on(Duration::from_secs(601_000));
    let asked = client.reach.asked.lock().len();
    assert_eq!(agreed(&client, read()), None, "they said it long ago");
    let after = client.reach.asked.lock().split_off(asked);
    let asks_on = |(_, request): &(NodeId, Request)| {
        matches!(request, Request::Shard(_, Call::Successions(_)))
    };
    assert!(after.iter().all(asks_on), "nothing else is asked meanwhile");
    *client.reach.sit.lock() = crate::signed::moment(client.now());
    assert_eq!(agreed(&client, read()), Some(value(1)), "they sit still");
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
    assert_eq!(
        client.now(),
        Deadline::from_millis(10),
        "the runtime's clock"
    );
}

#[test]
fn a_client_spreads_its_vertices_once_a_call_was_outrun() {
    let client = client(Nodes::new(&[], registry(&[])), &[]);
    assert_eq!(client.settling(None), Settling::Beside, "none was");
    let again = client.settling(Some((Settling::Beside, &Abort::Redrawn)));
    assert_eq!(again, Settling::Around, "the one outrun");
    assert_eq!(client.settling(None), Settling::Apart, "the next");
}

/// `registry`, in which `judges` run a judge.
fn judging(registry: &Registry, judges: &[u8]) -> Registry {
    let mut out = Vec::new();
    registry.encode(&mut out).unwrap();
    let at = out.len().saturating_sub(22);
    out.truncate(at);
    out.extend_from_slice(&u32::try_from(judges.len()).unwrap().to_le_bytes());
    for judge in judges {
        out.extend_from_slice(&u64::from(*judge).to_le_bytes());
        out.extend_from_slice(&[*judge; 32]);
    }
    out.extend_from_slice(&[0; 18]);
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
fn a_client_knows_the_version_and_allowance_of_each_app_installed() {
    let digest = Digest::component(b"shop 1");
    let allowance = Allowance::new(Fuel::new(7), ReadFuel::MOST, Heap::MOST, Bodies::MOST);
    let registry = laid_with(
        &halves(),
        (&[1, 2, 3], &[]),
        &[],
        &[],
        Some(("shop", digest, allowance)),
    );
    let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
    assert!(client.learn().now_or_never().unwrap());
    let shop: AppName = "shop".parse().unwrap();
    assert_eq!(
        client.installed(SpaceId::DEFAULT, &shop),
        Some((Editions::new(digest), allowance))
    );
    let other: AppName = "other".parse().unwrap();
    assert_eq!(
        client.installed(SpaceId::DEFAULT, &other),
        None,
        "not installed"
    );
    assert_eq!(
        client.installed(SpaceId::new(77), &shop),
        None,
        "unknown space"
    );
    let shared = std::sync::Arc::new(client);
    assert_eq!(
        <std::sync::Arc<_> as crate::shards::Shards>::installed(&shared, SpaceId::DEFAULT, &shop),
        Some((Editions::new(digest), allowance)),
        "shared, as the HTTP entry holds it"
    );
}

#[test]
fn a_client_knows_how_each_space_is_searchable() {
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert!(client.learn().now_or_never().unwrap());
    assert_eq!(
        client.searchable(SpaceId::DEFAULT),
        Some(oleaph_storage::Searchable::Not),
        "known, and not declared"
    );
    assert_eq!(client.searchable(SpaceId::new(77)), None, "unknown");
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

/// A call that only reads may run for long, so it is waited for longer than
/// one that writes, or that reads a few keys.
#[test]
fn a_call_that_only_reads_is_waited_for_until_it_may_have_burned_its_fuel() {
    let call = |access| crate::fixture::call("get", &["a"]).with_access(access);
    let limits = |asked: Call| {
        let whole = whole(&asked);
        (whole, once(&Request::Shard(ShardId::FIRST, asked)))
    };
    let through = |access| limits(Call::Propose(Command::Call(call(access))));
    let query = Query::new(Version::ZERO, Deadline::ZERO, call(Access::Read)).unwrap();
    assert_eq!(
        limits(Call::Query(Box::new(query))),
        (RUN_TIMEOUT, RUN_TIMEOUT)
    );
    assert_eq!(through(Access::Read), (RUN_TIMEOUT, RUN_TIMEOUT));
    assert_eq!(through(Access::Write), (CALL_TIMEOUT, ASK_TIMEOUT));
    assert_eq!(limits(Call::Begin), (CALL_TIMEOUT, ASK_TIMEOUT));
    assert_eq!(once(&Request::Map), ASK_TIMEOUT);
}

/// A transaction of many writes takes seconds to apply, wherever it commits.
#[test]
fn a_transaction_of_many_writes_is_waited_for_longer_than_a_small_one() {
    use oleaph_storage::{Draft, Prepare, Primary, Whole};
    let limits = |writes: u32| {
        let mut draft = Draft::new(Version::ZERO);
        for write in 0..writes {
            draft.put(write.to_le_bytes(), "");
        }
        let part = draft.into_part(SpaceId::DEFAULT);
        let (id, deadline) = (TxnId::new(1), Deadline::from_millis(9));
        let primary = || Primary::new(SpaceId::DEFAULT, "a");
        let prepare = Prepare::alone(id, primary(), deadline, part.clone()).unwrap();
        let alone = Whole::new(id, primary(), deadline, part);
        let alone = alone.unwrap().unwrap();
        [Command::Prepare(prepare), Command::Whole(alone)].map(|command| {
            let asked = Call::Propose(command);
            let whole = whole(&asked);
            (whole, once(&Request::Shard(ShardId::FIRST, asked)))
        })
    };
    let (moments, long) = ((CALL_TIMEOUT, ASK_TIMEOUT), (RUN_TIMEOUT, RUN_TIMEOUT));
    assert_eq!(limits((1 << 16) - 1), [moments, moments]);
    assert_eq!(limits(1 << 16), [long, long]);
}
