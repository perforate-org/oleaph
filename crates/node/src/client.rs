//! The node binary as a client of a cluster.
//!
//! It joins with [`join`], then runs a session, one transaction across
//! every shard its operations touch, from the command line ([`session`]),
//! or serves one namespace to Redis clients, answering RESP over TCP
//! ([`redis`]). A node serves Redis clients itself too ([`Inside`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{Across, Client, Coordinator, Signer, Transacted};
use oleaph_consensus::NodeId;
use oleaph_crypto::KeyPurpose;
use oleaph_meta::Gateway as Served;
use oleaph_meta::NamespaceName;
use oleaph_net::{Endpoint, Inbox, Near, Quic, Wall};
use oleaph_resp::{Cluster, Namespaced, Topology, serve};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::group::Slots;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

use crate::NodeError;
use crate::args::{Gateway, Joining, Op, Session};
use crate::charter::Charter;
use crate::secret;

/// Runs `session` as one transaction and says what it read and how it
/// came out.
///
/// # Errors
///
/// When the secret cannot be read or the endpoint cannot start, no node
/// tells where the shards are, or an operation fails.
pub async fn session(session: &Session) -> Result<String, NodeError> {
    let joining = session.joining();
    let (_endpoint, client) = join(joining).await?;
    let mut txn = Coordinator::new(&client).begin(id(&client, joining, joining.namespace()).await?);
    let mut steps = Vec::new();
    for (namespace, op) in session.ops() {
        steps.push((id(&client, joining, namespace).await?, op));
    }
    // Leave the registry gives to mix the namespaces the steps name.
    let named: BTreeSet<NamespaceId> = steps.iter().map(|(namespace, _)| *namespace).collect();
    for one in &named {
        for other in named.range(one..).skip(1) {
            if let Some(mixed) = client.mixed(*one, *other) {
                txn.admit(mixed);
            }
        }
    }
    let mut shown = apply(&mut txn, &steps).await?;
    let outcome = match txn.commit().await {
        Transacted::Committed(version) => format!("committed at {version}"),
        Transacted::Aborted => "aborted: try again".to_owned(),
        Transacted::Rejected => "rejected".to_owned(),
        Transacted::Unknown | _ => "unknown: it may or may not have taken effect".to_owned(),
    };
    shown.push_str(&outcome);
    Ok(shown)
}

/// Joins the cluster as `joining` says: the endpoint the client reaches
/// it through, which must outlive it, and the client, which knows where
/// the shards are.
///
/// # Errors
///
/// When the secret cannot be read or the endpoint cannot start, a
/// charter cannot be read, or no node tells where the shards are.
pub async fn join(joining: &Joining) -> Result<(Endpoint, Client<Quic, Wall>), NodeError> {
    let (secret, _) = secret::load_or_create(joining.dir())?;
    let first = joining.peers().first().map(|(_, peer)| peer.addr());
    let endpoint = Endpoint::bind(local(first), &secret, BTreeMap::new())?;
    let entry = joining.peers().iter().cloned().collect();
    // Writes to a Byzantine fault tolerant shard are signed with the
    // caller key, so that no node can change them or write as this
    // client.
    let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
    let mut client =
        Client::new(endpoint.transport(), Wall::default(), entry, origin()?).signing(caller);
    if let Some(registry) = joining.registry() {
        client = Charter::read(registry)?.finding(client);
    }
    // A client that finds namespaces in the registry needs no node to map
    // the shards.
    if !client.learn().await && joining.registry().is_none() {
        return Err(NodeError::Unreached);
    }
    Ok((endpoint, client))
}

/// Serves `gateway`'s namespace to Redis clients until the process ends.
///
/// # Errors
///
/// When the gateway cannot join the cluster, the cluster has no such
/// namespace, or it cannot listen where it is asked to.
pub async fn redis(gateway: &Gateway) -> Result<(), NodeError> {
    let joining = gateway.joining();
    let (_endpoint, client) = join(joining).await?;
    let namespace = id(&client, joining, joining.namespace()).await?;
    let listener = TcpListener::bind(gateway.listen()).await?;
    let ready = format!(
        "serving {} to Redis clients at {}\n",
        joining.namespace().as_str(),
        listener.local_addr()?
    );
    let mut out = tokio::io::stdout();
    out.write_all(ready.as_bytes()).await?;
    out.flush().await?;
    serve(listener, Arc::new(Namespaced::new(client, namespace))).await;
    Ok(())
}

/// How many times a node looks for the namespace it serves to Redis
/// clients, [`FIND_PAUSE`] apart, before it gives up: a cluster just
/// founded has no leader to ask for a moment.
const FINDS: u32 = 120;

/// How long a node waits before it looks for the namespace again.
const FIND_PAUSE: Duration = Duration::from_millis(500);

/// Serving the default namespace to Redis clients from inside a node.
///
/// What the node's own replicas answer goes no further, which saves the
/// gateway's process and a round through the network. It stops when
/// dropped.
#[derive(Debug)]
pub struct Inside {
    task: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
}

impl Inside {
    /// Starts answering the Redis clients that connect to `listener`
    /// through `client`, as one Redis server, or as a node of a Redis
    /// Cluster when `clustering` says how to see it.
    ///
    /// # Errors
    ///
    /// When the listener has no address.
    pub fn start(
        listener: TcpListener,
        client: Client<Near, Wall>,
        clustering: Option<Clustering>,
    ) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let said = match inside(listener, client, clustering).await {
                Ok(()) => return,
                Err(error) => format!("not serving Redis clients: {error}\n"),
            };
            // Nothing is left to tell when the node cannot write either.
            drop(tokio::io::stderr().write_all(said.as_bytes()).await);
        });
        Ok(Self { task, addr })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// How often a node that serves Redis clients as a node of a Redis
/// Cluster looks at the cluster again: which shards there are, which
/// node leads each, and where the others serve Redis clients.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How a node that serves Redis clients as a node of a Redis Cluster sees
/// the cluster.
#[derive(Debug)]
pub struct Clustering {
    me: Served,
    inbox: Inbox,
}

impl Clustering {
    /// Node `me` serves Redis clients, and sees which node leads each
    /// shard through the replicas `inbox` delivers to.
    #[must_use]
    pub const fn new(me: Served, inbox: Inbox) -> Self {
        Self { me, inbox }
    }

    /// The cluster as `client` last learned it: the slots of each shard
    /// of `namespace`, led by the node its replica here follows, and the
    /// nodes that serve Redis clients.
    fn look(&self, client: &Client<Near, Wall>, namespace: NamespaceId) -> Cluster {
        let leader = |shard: ShardId| {
            let replica = self.inbox.replica(shard)?;
            replica.status().leader()
        };
        seen(
            self.me,
            &client.gateways(),
            client.shards(),
            namespace,
            leader,
        )
    }
}

/// The cluster as node `me` sees it, with `gateways` serving Redis clients:
/// the slots of each of `shards` of `namespace`, led by the node `leader`
/// names.
fn seen(
    me: Served,
    gateways: &[Served],
    shards: Vec<Shard>,
    namespace: NamespaceId,
    leader: impl Fn(ShardId) -> Option<NodeId>,
) -> Cluster {
    let mut cluster = Cluster::new(me.node().get(), me.addr());
    for gateway in gateways {
        cluster = cluster.gateway(gateway.node().get(), gateway.addr());
    }
    let shards = shards
        .into_iter()
        .filter(|shard| shard.namespace() == namespace);
    for shard in shards {
        if let (Some(slots), Some(leader)) = (Slots::of(shard.span()), leader(shard.id())) {
            cluster = cluster.led(slots, leader.get());
        }
    }
    cluster
}

impl Drop for Inside {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serves the default namespace to the Redis clients of `listener`
/// through `client`, once the cluster names it, as a node of a Redis
/// Cluster when `clustering` says how to see it.
async fn inside(
    listener: TcpListener,
    client: Client<Near, Wall>,
    clustering: Option<Clustering>,
) -> Result<(), NodeError> {
    let name = NamespaceName::default_name();
    let mut namespace = None;
    for _ in 0..FINDS {
        if client.learn().await {
            namespace = client.namespace(&name);
        }
        if namespace.is_some() {
            break;
        }
        tokio::time::sleep(FIND_PAUSE).await;
    }
    let namespace = namespace.ok_or(NodeError::NoNamespace(name))?;
    let Some(clustering) = clustering else {
        serve(listener, Arc::new(Namespaced::new(client, namespace))).await;
        return Ok(());
    };
    let topology = Arc::new(Topology::new(clustering.look(&client, namespace)));
    let keys = Arc::new(Namespaced::new(client, namespace).clustered(Arc::clone(&topology)));
    let looking = Arc::clone(&keys);
    let mut looks = tokio::time::interval(LOOK_EVERY);
    let look = async move {
        loop {
            let _at = looks.tick().await;
            // A look that learned nothing new shows the cluster as before.
            let _learned = looking.shards().learn().await;
            topology.set(clustering.look(looking.shards(), namespace));
        }
    };
    tokio::select! {
        () = serve(listener, keys) => {}
        () = look => {}
    }
    Ok(())
}

/// The namespace named `name`, as `client` learned the namespaces, or
/// else as it finds it in the registry `joining` names.
///
/// # Errors
///
/// When the cluster has no namespace of that name.
pub async fn id(
    client: &Client<Quic, Wall>,
    joining: &Joining,
    name: &NamespaceName,
) -> Result<NamespaceId, NodeError> {
    if let Some(id) = client.namespace(name) {
        return Ok(id);
    }
    let found = match joining.registry() {
        Some(_) => client.learn_named(name).await,
        None => None,
    };
    found.ok_or_else(|| NodeError::NoNamespace(name.clone()))
}

/// Applies `steps`, each an operation on a key of a namespace, to `txn`,
/// and shows each value read, one per line.
async fn apply(
    txn: &mut Across<'_, Client<Quic, Wall>>,
    steps: &[(NamespaceId, &Op)],
) -> Result<String, NodeError> {
    let mut shown = String::new();
    for (namespace, op) in steps {
        let namespace = *namespace;
        match op {
            Op::Get(key) => {
                let value = txn.get_in(namespace, key).await?;
                let value = value.map_or_else(
                    || "(none)".to_owned(),
                    |value| String::from_utf8_lossy(&value).into_owned(),
                );
                let _infallible = writeln!(shown, "{} = {value}", String::from_utf8_lossy(key));
            }
            Op::Put(key, value) => txn.put_in(namespace, key, value.clone()).await?,
            Op::Delete(key) => txn.delete_in(namespace, key).await?,
        }
    }
    Ok(shown)
}

/// Where a client binds to reach `peer`: any port, on any address of the
/// peer's family.
fn local(peer: Option<SocketAddr>) -> SocketAddr {
    let any = match peer {
        Some(SocketAddr::V6(_)) => Ipv6Addr::UNSPECIFIED.into(),
        Some(SocketAddr::V4(_)) | None => Ipv4Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(any, 0)
}

/// A number no other client of the cluster picks, but by chance.
pub(crate) fn origin() -> Result<u64, NodeError> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use oleaph_consensus::NodeId;
    use oleaph_meta::Gateway;
    use oleaph_resp::Cluster;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::group::{Slot, Slots};
    use oleaph_storage::{End, Span};

    use super::{Inside, local, origin, seen};

    #[test]
    fn a_gateway_sees_the_slots_of_its_namespace_s_shards_led_by_their_leaders() {
        let addr = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
        let one = Gateway::new(NodeId::new(1), addr(6391));
        let two = Gateway::new(NodeId::new(2), addr(6392));
        let middle = Slot::new(8000).unwrap().start().to_vec();
        let (ours, theirs) = (NamespaceId::new(1), NamespaceId::new(2));
        let left = Span::new(Vec::new(), End::Before(middle.clone())).unwrap();
        let right = Span::new(middle, End::Unbounded).unwrap();
        let shards = vec![
            Shard::new(ours, ShardId::new(1), left.clone(), Epoch::ZERO),
            Shard::new(ours, ShardId::new(2), right.clone(), Epoch::ZERO),
            // Another namespace's shard, led by node 2, spans every slot.
            Shard::new(
                theirs,
                ShardId::new(3),
                Span::new(Vec::new(), End::Unbounded).unwrap(),
                Epoch::ZERO,
            ),
        ];
        let leader = |shard: ShardId| match shard.get() {
            1 => Some(NodeId::new(1)),
            2 | 3 => Some(NodeId::new(2)),
            _ => None,
        };
        assert_eq!(
            seen(one, &[one, two], shards, ours, leader),
            Cluster::new(1, addr(6391))
                .gateway(2, addr(6392))
                .led(Slots::of(&left).unwrap(), 1)
                .led(Slots::of(&right).unwrap(), 2)
        );
    }

    #[test]
    fn a_client_binds_in_the_family_of_its_peer() {
        let v6: SocketAddr = "[::1]:7000".parse().unwrap();
        let v4: SocketAddr = "127.0.0.1:7000".parse().unwrap();
        assert_eq!(local(Some(v6)), "[::]:0".parse().unwrap(), "v6");
        assert_eq!(local(Some(v4)), "0.0.0.0:0".parse().unwrap(), "v4");
        assert_eq!(local(None), "0.0.0.0:0".parse().unwrap(), "none");
    }

    /// Whether connecting to `addr` is refused within a second.
    async fn refused_soon(addr: SocketAddr) -> bool {
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn serving_stops_once_dropped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Holds the listener, as serving does, until it is stopped.
        let task = tokio::spawn(async move {
            let _held = listener;
            std::future::pending::<()>().await;
        });
        let inside = Inside { task, addr };
        assert_eq!(inside.addr(), addr, "where it listens");
        assert!(
            tokio::net::TcpStream::connect(addr).await.is_ok(),
            "serving"
        );
        drop(inside);
        assert!(refused_soon(addr).await, "stopped");
    }

    #[test]
    fn origins_differ() {
        assert_ne!(origin().unwrap(), origin().unwrap(), "random");
    }
}
