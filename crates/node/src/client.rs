//! The node binary as a client of a cluster.
//!
//! It joins as an [`Entry`](oleaph_join::Entry) says, then runs a session, one transaction across
//! every shard its operations touch, from the command line ([`session`]),
//! or serves one namespace to Redis clients, answering RESP over TCP
//! ([`redis`]). A node serves Redis clients itself too ([`Inside`]).

mod certified;
pub mod chunks;
pub mod copies;
pub mod daemon;
mod faces;
pub(crate) mod gql;
pub mod keeping;
mod names;
mod sql;
pub mod tending;

pub use sql::Sql;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::future::{OptionFuture, join_all};
use oleaph_bft::{Credits, Posted, Standing, Tenancy, Till, second_of};
use oleaph_charter::{Charter, Keeps};
use oleaph_client::{
    Across, Client, Controller, Coordinator, Direct, Faced, Shards as _, Time as _, Transacted,
};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Principal;
use oleaph_edge::{Entrance, Moved};
use oleaph_http::{Channels, Door};
use oleaph_join::resolve;
use oleaph_meta::Gateway as Served;
use oleaph_meta::{Assurance, NamespaceName, Outside};
use oleaph_net::{
    Hearing, Inbox, Near, Notice, Plane, Posts, Publisher, Quic, Running, Verdict, Vouching, Wall,
};
use oleaph_objects::Keys;
use oleaph_objects::s3::{Access, Gate, Keyring};
use oleaph_query::{Known, Queries};
use oleaph_raft::Herald;
use oleaph_resp::{Cluster, Databases, Namespaced, Relay, Server, Topology, serve};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::group::Slots;
use oleaph_storage::{
    Abort, Allowance, AppName, Bodies, Body, Deadline, Digest, Editions, Face, Install, Language,
    Published, Shown,
};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use self::certified::Certified;
use self::faces::{Faces, Named};
use self::names::Names;
use crate::NodeError;
use crate::args::installation::{Inquiry, Untold, listed, naming};
use crate::args::{Certificate, Entrances};
use crate::args::{Gateway, Installing, Joining, Lodger, Lodges, Numbered, Op, Session};
use crate::chores::install::told;

/// Runs `session` as one transaction and says what it read and how it
/// came out.
///
/// # Errors
///
/// When the secret cannot be read or the endpoint cannot start, no node
/// tells where the shards are, or an operation fails.
pub async fn session(session: &Session) -> Result<String, NodeError> {
    let joining = session.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let mut txn = Coordinator::new(&client).begin(resolve(&client, joining.namespace()).await?);
    let mut steps = Vec::new();
    for (namespace, op) in session.ops() {
        steps.push((resolve(&client, namespace).await?, op));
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
    let mut shown = apply(&client, &mut txn, &steps).await?;
    let outcome = match txn.try_commit().await? {
        Transacted::Committed(version) => format!("committed at {version}"),
        Transacted::Aborted => "aborted: try again".to_owned(),
        Transacted::Barred(why) => format!("refused: {why}"),
        Transacted::Rejected => "rejected".to_owned(),
        Transacted::Unknown | _ => "unknown: it may or may not have taken effect".to_owned(),
    };
    shown.push_str(&outcome);
    Ok(shown)
}

/// Has a namespace install what `installing` names, as one of its
/// controllers, and says so: each shard of a BFT one is told, and the meta
/// shard of a CFT one records it.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such namespace,
/// the file of an app cannot be read or holds none, or a shard refuses
/// it, as one does whose terms name this client no controller, or the
/// meta shard records it not.
pub async fn install(installing: Installing) -> Result<String, NodeError> {
    let (joining, inquiry) = installing.into_parts();
    let (endpoint, client) = joining.entry().join().await?;
    let namespace = resolve(&client, joining.namespace()).await?;
    let installation = match inquiry {
        Inquiry::Change(installation) => installation,
        Inquiry::Versions(app) => {
            let kept = editions(&client, namespace, &app).await?;
            return Ok(listed(&kept.ok_or(Untold::Uninstalled(app))?));
        }
    };
    let kept = match installation.turns() {
        Some(app) => editions(&client, namespace, app).await?,
        None => None,
    };
    let install = installation.read(kept.as_ref())?;
    let named = naming(&install, "");
    if let Install::App { body, .. } | Install::Trial { body, .. } = &install {
        // Its members compile it, and say whether it runs.
        crate::weigh_app(body)?;
    }
    if client.assurance(namespace) == Some(Assurance::Cft) {
        let name = joining.namespace();
        let (nodes, ask) = (client.peers(), endpoint.transport());
        let recorded = Outside::new(&nodes, &ask)
            .install(name.clone(), install)
            .await?;
        return Ok(format!("{}{named}", told(name, recorded)?));
    }
    Controller::new(&client)
        .install(namespace, &install)
        .await?;
    let name = joining.namespace();
    Ok(format!("ok: {name}'s shards installed it{named}"))
}

/// The versions of `app` that `namespace` keeps, if it installed it: as the
/// registry tells of a CFT one, and the shards of a BFT one.
async fn editions(
    client: &Client<Quic, Wall>,
    namespace: NamespaceId,
    app: &AppName,
) -> Result<Option<Editions>, NodeError> {
    if client.assurance(namespace) == Some(Assurance::Cft) {
        return Ok(client.installed(namespace, app).map(|(kept, _)| kept));
    }
    match Controller::new(client).versions(namespace, app).await {
        Ok(kept) => Ok(Some(kept)),
        Err(oleaph_client::Error::Refused(Abort::Uninstalled)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Opens, moves, pays for or erases the namespace `lodger` names, which shares
/// its shard with others, and says so; or tells what is left of what was paid.
///
/// # Errors
///
/// When it cannot join the cluster, or the namespace is not opened, not
/// moved or not erased, as one whose name is another's.
pub async fn lodge(lodger: &Lodger) -> Result<String, NodeError> {
    let joining = lodger.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let name = joining.namespace();
    match lodger.lodges() {
        Lodges::Open => {
            let _id: NamespaceId = client.open(name).await?;
            Ok(format!("ok: {name} is open"))
        }
        Lodges::OpenFor(owner) => {
            client.open_for(name, owner).await?;
            Ok(format!("ok: {name} is open for {owner}"))
        }
        Lodges::Move(to) => {
            client.rehouse(name, to).await?;
            Ok(format!("ok: {name} is on {to}"))
        }
        Lodges::Reserve(to) => {
            client.reserve(name, to).await?;
            Ok(format!("ok: {name} has {to} to itself"))
        }
        Lodges::Pay(paid) => {
            client.pay(name, paid).await?;
            Ok(format!("ok: {paid} credits were paid for {name} in all"))
        }
        Lodges::Balance => {
            let (shard, tenancy) = client.tenancy(name).await?;
            let till = till(joining.entry().charters(), shard)?;
            let second = second_of(Deadline::of(SystemTime::now()));
            Ok(balance(till, &tenancy, second))
        }
        Lodges::Erase => {
            client.erase(name).await?;
            Ok(format!("ok: {name} is erased"))
        }
    }
}

/// The seconds of a day.
const DAY: u64 = 24 * 60 * 60;

/// Where the namespaces of `shard` pay for it, as the one of `charters` that
/// charters it says; `None` when it says nothing.
fn till(charters: &[PathBuf], shard: ShardId) -> Result<Option<Till>, NodeError> {
    for path in charters {
        let charter = Charter::read(path)?;
        if let Keeps::Shared(shared) = charter.keeps()
            && charter.shard() == shard
        {
            return Ok(shared.till());
        }
    }
    Ok(None)
}

/// What a namespace of `tenancy` has left in `second`, where it pays at
/// `till`, and for how long it may write, or until when it is kept; or that it
/// pays nothing.
fn balance(till: Option<Till>, tenancy: &Tenancy, second: u64) -> String {
    let bytes = tenancy.usage().stored().bytes();
    let Some(till) = till else {
        return format!("holds {bytes} bytes, for free");
    };
    let prices = till.prices();
    let paid = tenancy.account().paid();
    let (left, kept) = (tenancy.left(prices, second), prices.reserve(bytes));
    let writes = writes((left, kept), tenancy.lasts(prices, second));
    let outlook = outlook(writes, (tenancy.standing(), till), second);
    format!(
        "{left} credits left of {paid} paid, {kept} of them kept to hold it and its {bytes} bytes: {outlook}"
    )
}

/// What `writes` says of a namespace, or that it was erased or will be, as it
/// stands so in `second` and pays at `till`.
fn outlook(writes: String, (standing, till): (Standing, Till), second: u64) -> String {
    let over = match (standing, till.grace()) {
        (Standing::Ended, _) => return "was not paid for, and is being erased".to_owned(),
        (Standing::Owing(since), Some(grace)) => since.saturating_add(grace),
        _ => return writes,
    };
    let days = over.saturating_sub(second).div_euclid(DAY);
    format!("{writes}, and is erased in {days} days if it still owes then")
}

/// Whether a namespace takes writes that has so many credits `left` and keeps
/// so many, and for how long if it makes none: that `lasts`.
fn writes((left, kept): (Credits, Credits), lasts: Option<Duration>) -> String {
    if left <= kept {
        return "takes no writes until more is paid".to_owned();
    }
    lasts.map_or_else(
        || "takes writes until it used the rest".to_owned(),
        |lasts| {
            let days = lasts.as_secs().div_euclid(DAY);
            format!("takes writes for {days} days if it makes none")
        },
    )
}

/// Serves `joining`'s namespace to an AI as an MCP server, over standard
/// input and output, until standard input ends.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such namespace,
/// or standard input or output fails.
pub async fn mcp(joining: &Joining) -> Result<(), NodeError> {
    let (_endpoint, client) = joining.entry().join().await?;
    let namespace = resolve(&client, joining.namespace()).await?;
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    let served = oleaph_mcp::Served::new(Direct::new(&client), namespace);
    oleaph_mcp::serve(served, input, tokio::io::stdout()).await?;
    Ok(())
}

/// Serves `gateway`'s namespace to Redis clients until the process ends.
///
/// # Errors
///
/// When the gateway cannot join the cluster, the cluster has no such
/// namespace, or it cannot listen where it is asked to.
pub async fn redis(gateway: &Gateway) -> Result<(), NodeError> {
    // It reads the libraries `FUNCTION LOAD` loads.
    crate::speak_lua();
    let joining = gateway.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let namespace = resolve(&client, joining.namespace()).await?;
    let listener = TcpListener::bind(gateway.listen()).await?;
    let ready = format!(
        "serving {} to Redis clients at {}\n",
        joining.namespace().as_str(),
        listener.local_addr()?
    );
    let mut out = tokio::io::stdout();
    out.write_all(ready.as_bytes()).await?;
    out.flush().await?;
    serve(
        listener,
        Arc::new(Databases::new(Namespaced::new(client, namespace))),
        Arc::default(),
    )
    .await;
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
    /// Cluster when `clustering` says how to see it, with what they
    /// publish spread as `publishing` says. Besides the default namespace,
    /// database 0, they reach each `numbered` one by its number.
    ///
    /// # Errors
    ///
    /// When the listener has no address.
    pub fn start(
        listener: TcpListener,
        client: Client<Near, Wall>,
        clustering: Option<Clustering>,
        numbered: Numbered,
        publishing: Publishing,
    ) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let serving = inside(listener, client, clustering, numbered, publishing);
            let said = match serving.await {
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

/// Answers HTTP requests that call the apps namespaces installed, from
/// inside a node, as [`oleaph_http`] says: what the node's own replicas
/// answer goes no further. It stops when dropped.
#[derive(Debug)]
pub struct Web {
    task: tokio::task::JoinHandle<()>,
    origin: String,
    door: (Scheme, SocketAddr),
}

/// Whether HTTP requests come over TLS, as a URL says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Http,
    Https,
}

impl std::fmt::Display for Scheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Http => "http",
            Self::Https => "https",
        })
    }
}

/// Where the clients of a node's HTTP server come in.
#[derive(Debug)]
pub struct Doors {
    listener: TcpListener,
    /// What it encrypts with, if it does, and where those come in then who do
    /// not, to be sent to the other door.
    secure: Option<(Certificate, Option<TcpListener>)>,
}

/// The [`Doors`] of a server that has begun.
struct Opened {
    addr: SocketAddr,
    entrance: Entrance,
    certified: Option<Certified>,
    /// Those who come in by the other door, and where they are sent.
    moving: Option<(Moved, TcpListener)>,
}

impl Doors {
    /// Those that `entrances` say.
    ///
    /// # Errors
    ///
    /// When another listens there.
    pub async fn at(entrances: &Entrances) -> std::io::Result<Self> {
        let (addr, secure) = match entrances {
            Entrances::Plain(addr) => (addr, None),
            Entrances::Edge {
                addr,
                certificate,
                plain,
            } => {
                let plain = match plain {
                    Some(plain) => Some(TcpListener::bind(plain).await?),
                    None => None,
                };
                (addr, Some((certificate.clone(), plain)))
            }
        };
        let listener = TcpListener::bind(addr).await?;
        Ok(Self { listener, secure })
    }

    /// The same, of a server that gives apps their origins by `hosting`.
    fn opened(self, hosting: Option<&oleaph_http::Hosting>) -> std::io::Result<Opened> {
        let addr = self.listener.local_addr()?;
        let Some((certificate, plain)) = self.secure else {
            return Ok(Opened {
                addr,
                entrance: Entrance::plain(self.listener),
                certified: None,
                moving: None,
            });
        };
        let spoken = Entrance::SPOKEN;
        let certified = Certified::of(certificate, ("HTTP", spoken))?;
        let port = hosting.map_or_else(|| Some(addr.port()), oleaph_http::Hosting::port);
        let moved = Moved::to(port);
        Ok(Opened {
            addr,
            entrance: Entrance::edge(self.listener, certified.tls().clone()),
            certified: Some(certified),
            moving: plain.map(|plain| (moved, plain)),
        })
    }
}

impl Web {
    /// Starts answering the HTTP requests of those who come in by `doors`
    /// through `client`, as `serving` says, with the pages of the apps kept
    /// as `pages` says.
    ///
    /// # Errors
    ///
    /// When a door has no address, or its certificate is of no use.
    pub fn start(
        doors: Doors,
        client: Client<Near, Wall>,
        (serving, pages): (Serving, oleaph_http::Keeping),
        broadcasting: Arc<Broadcasting>,
    ) -> std::io::Result<Self> {
        let hosting = serving.hosting.clone();
        let Opened {
            addr,
            entrance,
            certified,
            moving,
        } = doors.opened(hosting.as_ref())?;
        let scheme = if certified.is_some() {
            Scheme::Https
        } else {
            Scheme::Http
        };
        let mut origin = format!("{scheme}://{addr}");
        if let Some((_, plain)) = &moving {
            write!(
                origin,
                ", and sending those there who ask http://{}",
                plain.local_addr()?
            )
            .map_err(std::io::Error::other)?;
        }
        let apps = Arc::new(Apps::new(client, serving));
        let looks = Arc::clone(&apps);
        let task = tokio::spawn(async move {
            tokio::select! {
                () = broadcasting.serve(entrance, apps, pages) => {}
                Some(()) = OptionFuture::from(certified.map(Certified::renew)) => {}
                Some(()) = OptionFuture::from(moving.map(|(moved, plain)| moved.serve(plain))) => {}
                () = look(&looks.client, |_| {}) => {}
                () = looks.keep_faces() => {}
                () = broadcasting.believing(&looks.client) => {}
            }
        });
        Ok(Self {
            task,
            origin,
            door: (scheme, addr),
        })
    }

    /// The origin it answers at, by its address, and that whose visitors it
    /// sends there, if there is one.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The scheme of its origin, and where it listens.
    pub(crate) const fn door(&self) -> (Scheme, SocketAddr) {
        self.door
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Answers S3 requests for the buckets of namespaces, from inside a
/// node, as [`oleaph_objects::s3`] says. It stops when dropped.
#[derive(Debug)]
pub struct Buckets {
    task: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
}

impl Buckets {
    /// Starts answering the S3 requests of the connections to `listener`
    /// through `client`, signed by the keys of `keyring`.
    ///
    /// # Errors
    ///
    /// When the listener has no address.
    pub fn start(
        listener: TcpListener,
        client: Client<Near, Wall>,
        keyring: Keyring,
    ) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let client = Arc::new(client);
        let gate = Arc::new(Keyholder { client, keyring });
        let looks = Arc::clone(&gate);
        let task = tokio::spawn(async move {
            tokio::select! {
                () = oleaph_objects::s3::serve(listener, gate) => {}
                () = look(&looks.client, |_| {}) => {}
            }
        });
        Ok(Self { task, addr })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Buckets {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The namespaces a node's client reaches, opened by the access keys of
/// a keyring.
struct Keyholder {
    client: Arc<Client<Near, Wall>>,
    keyring: Keyring,
}

impl Gate for Keyholder {
    type Store<'gate> = Keys<'gate, Arc<Client<Near, Wall>>>;

    async fn access(&self, id: &str) -> Option<Access> {
        let keyed = self.keyring.get(id)?;
        named(&self.client, keyed.namespace())
            .await
            .map(|namespace| keyed.opens(namespace))
    }

    fn store(&self, namespace: NamespaceId) -> Self::Store<'_> {
        Keys::of(&self.client, namespace)
    }
}

/// How a node serves those who ask it over HTTP.
#[derive(Debug)]
pub struct Serving {
    /// What it checks the chains of callers with.
    trust: oleaph_crypto::Trust,
    /// Where each app has an origin of its own, if anywhere.
    hosting: Option<oleaph_http::Hosting>,
    /// What tells which app a domain is of, if it serves any.
    names: Option<Names>,
    /// The namespaces that anyone who reaches it may read, and how.
    open: BTreeSet<(Door, NamespaceName)>,
}

impl Serving {
    /// It checks the chains of callers with `trust`, serves apps at their
    /// own origins under `hosting` if given, and at the domains that the name
    /// server at `domains` says are theirs, if given, and lets anyone read the
    /// namespaces `open` as it says.
    ///
    /// # Errors
    ///
    /// When what asks the name server cannot be made.
    pub fn new(
        trust: oleaph_crypto::Trust,
        (hosting, domains): (Option<oleaph_http::Hosting>, Option<SocketAddr>),
        open: BTreeSet<(Door, NamespaceName)>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            trust,
            hosting,
            names: domains.map(Names::told_by).transpose()?,
            open,
        })
    }
}

/// The apps a node's client reaches, by the names of their namespaces.
struct Apps {
    client: Arc<Client<Near, Wall>>,
    /// How it serves those who ask.
    serving: Serving,
    /// The catalogs its queries have read.
    known: Arc<Known>,
    /// How the body of each digest meets the web, once read: a body never
    /// changes, so neither does its face.
    faces: Mutex<BTreeMap<Digest, Face>>,
    /// How the apps meet the web whose digests the registry does not tell.
    told: Faces,
}

/// Runs the queries that clients send this node, near the shards it leads.
#[derive(Debug)]
pub(crate) struct Runs {
    client: Client<Near, Wall>,
    /// The catalogs they have read.
    known: Arc<Known>,
}

impl Runs {
    /// Runs those sent to `server` as `client`, for as long as it is kept.
    pub(crate) fn on(server: &oleaph_net::Server, client: Client<Near, Wall>) -> Arc<Self> {
        let known = Arc::new(Known::nothing());
        let runs = Arc::new(Self { client, known });
        server.run_with(Arc::<Self>::downgrade(&runs));
        runs
    }
}

impl Running for Runs {
    fn run(self: Arc<Self>, queries: Vec<u8>) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>> {
        Box::pin(async move {
            Queries::knowing(&self.client, Arc::clone(&self.known))
                .run_sent(&queries)
                .await
        })
    }
}

impl Apps {
    /// The apps `client` reaches, served as `serving` says.
    fn new(client: Client<Near, Wall>, serving: Serving) -> Self {
        Self {
            client: Arc::new(client),
            serving,
            known: Arc::new(Known::nothing()),
            faces: Mutex::new(BTreeMap::new()),
            told: Faces::default(),
        }
    }

    /// How `app` meets the web, which its shards tell of.
    async fn ask_face(&self, app: Named) -> Option<Faced> {
        let now = Wall::default().now();
        let told = Direct::new(&self.client).face(app.0, &app.1).await;
        let (_digest, faced) = told.ok()?;
        self.told.tell(app, faced, now);
        Some(faced)
    }

    /// How the body of `digest` meets the web, read with `allowance`: by its
    /// procedures while the body is not to be had.
    async fn read_face(&self, digest: Digest, allowance: Allowance) -> Face {
        let known = self
            .faces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&digest)
            .copied();
        if let Some(face) = known {
            return face;
        }
        // Fetching the body, and compiling it, may take a while.
        let read = tokio::task::spawn_blocking(move || {
            let body = oleaph_storage::module(digest)?;
            Some(oleaph_storage::face(
                Language::Wasm,
                Body::new(digest, &body, allowance),
            ))
        })
        .await;
        // A body not to be had yet is read again by the next request.
        let Ok(Some(face)) = read else {
            return Face::Procedures;
        };
        let _first = self
            .faces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(digest, face);
        face
    }

    /// Asks the shards of the apps requests come for how they meet the web
    /// again, every [`LOOK_EVERY`], for good.
    async fn keep_faces(&self) {
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            let wanted = self.told.wanted(Wall::default().now()).into_iter();
            // What was told of one whose shards do not answer lapses.
            let _faces = join_all(wanted.map(|app| self.ask_face(app))).await;
        }
    }
}

/// Has `client` learn the namespaces and where their shards are again
/// every [`LOOK_EVERY`], for good, and `learned` what it learns each time.
async fn look(client: &Client<Near, Wall>, learned: impl Fn(&Client<Near, Wall>)) {
    let mut every = tokio::time::interval(LOOK_EVERY);
    loop {
        let _at = every.tick().await;
        // A look that learned nothing new routes as before.
        let _learned = client.learn().await;
        learned(client);
    }
}

/// The namespace `client` knows by `name`, looking again if it knows
/// none, as one made since it last looked.
async fn named(client: &Client<Near, Wall>, name: &str) -> Option<NamespaceId> {
    let name: NamespaceName = name.parse().ok()?;
    if let Some(id) = client.usable(&name) {
        return Some(id);
    }
    client.resolve(&name).await.ok()
}

impl oleaph_http::Apps for Apps {
    type Objects<'apps> = Keys<'apps, Arc<Client<Near, Wall>>>;

    fn trust(&self) -> &oleaph_crypto::Trust {
        &self.serving.trust
    }

    fn hosting(&self) -> Option<&oleaph_http::Hosting> {
        self.serving.hosting.as_ref()
    }

    fn objects(&self, namespace: NamespaceId) -> Self::Objects<'_> {
        Keys::of(&self.client, namespace)
    }

    async fn namespace(&self, name: &str) -> Option<NamespaceId> {
        named(&self.client, name).await
    }

    async fn texts(&self, name: &str) -> Result<Vec<String>, oleaph_http::Untold> {
        match &self.serving.names {
            Some(names) => names.texts(name).await,
            None => Ok(Vec::new()),
        }
    }

    async fn face(&self, namespace: NamespaceId, shown: &Shown) -> Faced {
        let unknown = Faced::new(Face::Procedures, Bodies::DEFAULT);
        let Some((editions, allowance)) = self.client.installed(namespace, shown.app()) else {
            // The registry tells of the apps of crash fault tolerant
            // namespaces: the shards of others tell of theirs.
            let app = (namespace, shown.clone());
            if let Some(faced) = self.told.get(&app, Wall::default().now()) {
                return faced;
            }
            return self.ask_face(app).await.unwrap_or(unknown);
        };
        let Some(digest) = editions.shown(shown.edition()) else {
            return unknown;
        };
        let face = self.read_face(digest, allowance).await;
        Faced::new(face, allowance.bodies())
    }

    fn witness(&self, namespace: NamespaceId) -> oleaph_http::Witness {
        if self.client.assurance(namespace) == Some(Assurance::Cft) {
            oleaph_http::Witness::Node
        } else {
            oleaph_http::Witness::Caller
        }
    }

    async fn standing(
        &self,
        namespace: NamespaceId,
        app: &AppName,
        keys: Vec<Vec<u8>>,
    ) -> Result<oleaph_http::Standing, oleaph_client::Error> {
        let direct = Direct::new(&self.client);
        let shown = app.clone().into();
        let installed = direct.face(namespace, &shown);
        let ((digest, _face), values) =
            futures_util::try_join!(installed, direct.get_all(namespace, &keys))?;
        Ok(oleaph_http::Standing::new(digest, values))
    }

    async fn call(
        &self,
        namespace: NamespaceId,
        call: oleaph_storage::Call,
    ) -> Result<oleaph_storage::Interpreted, oleaph_client::Error> {
        Direct::new(&self.client).run_call(namespace, &call).await
    }

    async fn search(
        &self,
        namespace: NamespaceId,
        search: oleaph_client::Search,
        quality: oleaph_client::Quality,
    ) -> Result<Vec<oleaph_client::Hit>, oleaph_client::Error> {
        Direct::new(&self.client)
            .search(namespace, &search, quality)
            .await
    }

    async fn ask(
        &self,
        namespace: NamespaceId,
        question: String,
        quality: oleaph_client::Quality,
    ) -> Result<oleaph_client::Answered, oleaph_client::Error> {
        Direct::new(&self.client)
            .ask(namespace, &question, quality)
            .await
    }

    fn is_open(&self, namespace: NamespaceId, door: Door) -> bool {
        let mut open = self.serving.open.iter();
        open.any(|(opened, name)| *opened == door && self.client.namespace(name) == Some(namespace))
    }

    async fn query(
        &self,
        namespace: NamespaceId,
        caller: Option<&Principal>,
        query: oleaph_query::json::Request,
    ) -> Result<oleaph_query::Answer, oleaph_query::Unanswered> {
        Queries::knowing(&self.client, Arc::clone(&self.known))
            .read_as(namespace, caller, query.text().clone(), query.parameters())
            .await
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
        let Some(leader) = leader(shard.id()) else {
            continue;
        };
        for slots in shard.keys().iter().filter_map(|span| Slots::of(&span)) {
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

/// Serves the default namespace to Redis clients of `listener` as
/// database 0, and each `numbered` one as its number, through `client`,
/// once the cluster names them, as a node of a Redis Cluster when
/// `clustering` says how to see it, with what they publish spread as
/// `publishing` says.
async fn inside(
    listener: TcpListener,
    client: Client<Near, Wall>,
    clustering: Option<Clustering>,
    numbered: Numbered,
    publishing: Publishing,
) -> Result<(), NodeError> {
    let client = Arc::new(client);
    let first = NamespaceName::default_name();
    let names: Vec<_> = std::iter::once(&first)
        .chain(numbered.iter().map(|(_, name)| name))
        .collect();
    let mut found = found(&client, &names).await?.into_iter();
    let namespace = found
        .next()
        .ok_or(oleaph_join::Error::NoNamespace(first.clone()))?;
    publishing.aim(&client);
    let server = publishing.server();
    let topology = clustering
        .as_ref()
        .map(|clustering| Arc::new(Topology::new(clustering.look(&client, namespace))));
    let keys = Namespaced::new(Arc::clone(&client), namespace);
    let mut databases = Databases::new(match &topology {
        Some(topology) => keys.clustered(Arc::clone(topology)),
        None => keys,
    });
    for ((number, _), id) in numbered.iter().zip(found) {
        databases = databases.numbered(number, Namespaced::new(Arc::clone(&client), id));
    }
    let mut looks = tokio::time::interval(LOOK_EVERY);
    let look = async move {
        loop {
            let _at = looks.tick().await;
            // A look that learned nothing new shows the cluster as before.
            let _learned = client.learn().await;
            publishing.aim(&client);
            if let (Some(clustering), Some(topology)) = (&clustering, &topology) {
                topology.set(clustering.look(&client, namespace));
            }
        }
    };
    tokio::select! {
        () = serve(listener, Arc::new(databases), server) => {}
        () = look => {}
    }
    Ok(())
}

/// The namespaces named `names`, in their order, once `client` learned
/// them all, as it looks again [`FIND_PAUSE`] apart.
///
/// # Errors
///
/// When one is still unknown after [`FINDS`] looks, or `client` has no
/// charter of a BFT one.
async fn found(
    client: &Client<Near, Wall>,
    names: &[&NamespaceName],
) -> Result<Vec<NamespaceId>, NodeError> {
    let mut missed = NodeError::from(oleaph_join::Error::Unreached);
    for _ in 0..FINDS {
        if client.learn().await {
            match ids(client, names).await {
                Ok(ids) => return Ok(ids),
                Err(error) => missed = error,
            }
        }
        tokio::time::sleep(FIND_PAUSE).await;
    }
    Err(missed)
}

/// The namespaces named `names`, in their order, as [`id`] finds each.
async fn ids(
    client: &Client<Near, Wall>,
    names: &[&NamespaceName],
) -> Result<Vec<NamespaceId>, NodeError> {
    let mut ids = Vec::new();
    for name in names {
        ids.push(resolve(client, name).await?);
    }
    Ok(ids)
}

/// Applies `steps`, each an operation on a key of a namespace, to `txn`,
/// and shows each value read, one per line.
async fn apply(
    client: &Client<Quic, Wall>,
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
            Op::Search(query) => {
                let search = oleaph_client::Search::new(query.as_str(), SEARCHED);
                let declared = oleaph_client::Quality::Declared;
                for hit in Direct::new(client)
                    .search(namespace, &search, declared)
                    .await?
                {
                    let _infallible = writeln!(shown, "{}", crate::index::line(&hit));
                }
            }
        }
    }
    Ok(shown)
}

/// How many passages a client's `search` shows.
const SEARCHED: u16 = 10;

// Spreading what Redis clients publish at a node to the other nodes that
// serve Redis clients, so that a client hears a message whichever node it
// listens at, as in a Redis Cluster. Each node it spreads to has a queue
// and a task of its own, which publishes in order over one stream. A
// message that a full queue has no room for, or that the node cannot take
// in time, is dropped: messages on channels reach those who listen at
// most once, and are kept nowhere.

/// How many messages wait for one node at most.
const QUEUE: usize = 1 << 12;

/// How long a node may take to take a message before the stream to it is
/// dropped, and the message with it.
const DEADLINE: Duration = Duration::from_secs(2);

/// A message published on a channel: whose, the channel and the message.
type Spreading = (Plane, Arc<[u8]>, Arc<[u8]>);

/// What a node hears that the others publish: what their Redis clients
/// publish, for its own, and what their apps publish, for its apps'
/// `WebSockets`. What comes before those who listen do is dropped.
#[derive(Debug, Default)]
pub struct Hearers {
    redis: OnceLock<Arc<Server>>,
    apps: OnceLock<Arc<Channels>>,
    /// Whom to believe of what the apps of BFT shards publish.
    vouching: Arc<Vouching>,
}

impl Hearers {
    /// Whether to believe one node alone of what is published on
    /// `channel`: unless a committee keeps its app's shards, for which one
    /// says nothing.
    fn believes(&self, channel: &[u8]) -> bool {
        Channels::namespace(channel).is_some_and(|namespace| !self.vouching.knows(namespace))
    }

    /// The channel of an app to hand `message` out on now, if enough
    /// members told by now, with `from`, that it was published there, as
    /// `noticed` says.
    fn vouched<'channel>(
        &self,
        from: NodeId,
        noticed: &'channel [u8],
        message: &[u8],
    ) -> Option<&'channel [u8]> {
        let (notice, channel) = Notice::split(noticed)?;
        let told = (Channels::namespace(channel)?, channel, message);
        (self.vouching.heard(from, notice, told) == Verdict::Hand).then_some(channel)
    }
}

impl Hearing for Hearers {
    fn hear(&self, from: NodeId, plane: Plane, channel: &[u8], message: &[u8]) {
        match plane {
            Plane::Redis => {
                if let Some(server) = self.redis.get() {
                    server.hear(channel, message);
                }
            }
            Plane::Apps => {
                if let (true, Some(channels)) = (self.believes(channel), self.apps.get()) {
                    channels.hear(channel, message);
                }
            }
            Plane::Committee => {
                let vouched = self.vouched(from, channel, message);
                if let (Some(on), Some(channels)) = (vouched, self.apps.get()) {
                    channels.hear(on, message);
                }
            }
        }
    }
}

/// How a node's Redis clients publish on channels: to each other, and
/// through the other nodes that serve Redis clients, to theirs.
#[derive(Debug)]
pub struct Publishing {
    me: NodeId,
    server: Arc<Server>,
    spread: Arc<Spread>,
}

impl Publishing {
    /// Publishing for node `me`, which reaches the others over `quic` and
    /// hears from them through `hearers`.
    #[must_use]
    pub fn new(me: NodeId, quic: Quic, hearers: &Hearers) -> Self {
        let spread = Arc::new(Spread::new(Plane::Redis, quic));
        let relay: Arc<dyn Relay> = Arc::<Spread>::clone(&spread);
        let server = Arc::new(Server::relaying(relay));
        let _first = hearers.redis.set(Arc::clone(&server));
        Self { me, server, spread }
    }

    /// The server the node's Redis clients connect to.
    #[must_use]
    pub fn server(&self) -> Arc<Server> {
        Arc::clone(&self.server)
    }

    /// Spreads to the other nodes that serve Redis clients, as `client`
    /// last learned them.
    pub fn aim(&self, client: &Client<Near, Wall>) {
        let nodes = client
            .gateways()
            .iter()
            .map(Served::node)
            .filter(|node| *node != self.me)
            .filter_map(|node| Some((node, client.peer(node)?)))
            .collect::<BTreeMap<_, _>>();
        self.spread.aim(nodes);
    }
}

/// How the `WebSockets` of a node's apps publish on channels: to each
/// other, and through every other node, to theirs.
#[derive(Debug)]
pub struct Broadcasting {
    me: NodeId,
    channels: Arc<Channels>,
    spread: Arc<Spread>,
    /// Whom to believe of what the apps of BFT shards publish.
    vouching: Arc<Vouching>,
}

impl Broadcasting {
    /// Broadcasting for node `me`, which reaches the others over `quic`
    /// and hears from them through `hearers`.
    #[must_use]
    pub fn new(me: NodeId, quic: Quic, hearers: &Hearers) -> Self {
        let spread = Arc::new(Spread::new(Plane::Apps, quic));
        let relay: Arc<dyn oleaph_http::Relay> = Arc::<Spread>::clone(&spread);
        let channels = Arc::new(Channels::relaying(relay));
        let _first = hearers.apps.set(Arc::clone(&channels));
        Self {
            me,
            channels,
            spread,
            vouching: Arc::clone(&hearers.vouching),
        }
    }

    /// Answers the HTTP requests of whoever comes in by `entrance` with
    /// the calls they ask `apps` for, their `WebSockets` on its channels, and
    /// their pages kept as `pages` says.
    async fn serve(&self, entrance: Entrance, apps: Arc<Apps>, pages: oleaph_http::Keeping) {
        oleaph_http::serve_with(entrance, apps, (Arc::clone(&self.channels), pages)).await;
    }

    /// Spreads to the other nodes `client` learns of from now on, until
    /// what this returns is dropped. A node that answers no HTTP requests
    /// spreads too: its replicas propose the calls that publish.
    pub fn aiming(self: Arc<Self>, client: Client<Near, Wall>) -> Aiming {
        let task = tokio::spawn(async move {
            look(&client, |learned| self.aim(learned.peers())).await;
        });
        Aiming { task }
    }

    /// Believes the committees `client` believes, every [`LOOK_EVERY`],
    /// for good, once it followed them on if someone else spoke for their
    /// shards.
    async fn believing(&self, client: &Client<Near, Wall>) {
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            if self.vouching.doubted() {
                client.learn_committees().await;
            }
            self.vouching.believe(client.committees());
        }
    }

    /// Spreads to every node of `peers` but this one: a node that serves
    /// no apps drops what it hears.
    fn aim(&self, mut peers: BTreeMap<NodeId, Peer>) {
        let _me = peers.remove(&self.me);
        self.spread.aim(peers);
    }
}

/// What apps publish as their calls apply, on the shards this node leads.
impl Herald for Broadcasting {
    fn herald(&self, namespace: NamespaceId, app: &AppName, published: &Published) {
        self.channels.announce(namespace, app, published);
    }
}

/// What apps publish on the BFT shards this node keeps a replica of: it
/// hands it to its own connections, as it applied what published it, and
/// tells every other node, which believes it once enough members do.
impl Posts for Broadcasting {
    fn post(&self, notice: Notice, namespace: NamespaceId, posted: &Posted) {
        let Some((channel, message)) = Channels::told(namespace, posted.app(), posted.published())
        else {
            return;
        };
        if self.vouching.own(notice) == Verdict::Hand {
            self.channels.hear(&channel, &message);
        }
        let channel = notice.on(&channel);
        self.spread.spread(Plane::Committee, &channel, &message);
    }
}

/// Keeps a node's [`Broadcasting`] aimed at the other nodes, until it is
/// dropped.
#[derive(Debug)]
pub struct Aiming {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Aiming {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Where messages published on the channels of one plane at this node
/// go.
#[derive(Debug)]
struct Spread {
    plane: Plane,
    quic: Quic,
    queues: Mutex<BTreeMap<NodeId, (Peer, mpsc::Sender<Spreading>)>>,
}

impl Spread {
    /// Spreads what is published on `plane` over `quic`, to no node yet;
    /// see [`Spread::aim`].
    fn new(plane: Plane, quic: Quic) -> Self {
        Self {
            plane,
            quic,
            queues: Mutex::default(),
        }
    }

    /// Spreads to `nodes` from now on, each reached as its peer says, and
    /// to no other.
    fn aim(&self, nodes: BTreeMap<NodeId, Peer>) {
        let mut queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        queues.retain(|node, (peer, _)| stays(peer, nodes.get(node)));
        for (node, peer) in nodes {
            if queues.contains_key(&node) {
                continue;
            }
            let (sender, receiver) = mpsc::channel(QUEUE);
            let publisher = Publisher::new(&self.quic, node, &peer);
            drop(tokio::spawn(publish(publisher, receiver)));
            let _new = queues.insert(node, (peer, sender));
        }
    }

    /// Hands `message`, published on `channel` of `plane` here, to each
    /// node it spreads to.
    fn spread(&self, plane: Plane, channel: &[u8], message: &[u8]) {
        let published: Spreading = (plane, Arc::from(channel), Arc::from(message));
        let queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, sender) in queues.values() {
            // A full queue drops the message for that node alone.
            let _sent = sender.try_send(published.clone());
        }
    }
}

/// Whether the queue to a node reached as `peer` stays, when the node is
/// now `aimed` at as it says: only if it is still reached the same way.
fn stays(peer: &Peer, aimed: Option<&Peer>) -> bool {
    aimed == Some(peer)
}

impl Relay for Spread {
    fn relay(&self, channel: &[u8], message: &[u8]) {
        self.spread(self.plane, channel, message);
    }
}

impl oleaph_http::Relay for Spread {
    fn relay(&self, channel: &[u8], message: &[u8]) {
        self.spread(self.plane, channel, message);
    }
}

/// Publishes what comes on `receiver` through `publisher`, until the
/// queue is dropped.
async fn publish(mut publisher: Publisher, mut receiver: mpsc::Receiver<Spreading>) {
    while let Some((plane, channel, message)) = receiver.recv().await {
        // One the node could not take is gone; the next opens a new stream.
        let _published = publisher
            .publish((plane, &channel), &message, DEADLINE)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use oleaph_bft::Prices;
    use oleaph_consensus::NodeId;
    use oleaph_meta::Gateway;
    use oleaph_resp::Cluster;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::group::{Slot, Slots};
    use oleaph_storage::{End, Span};

    use super::{
        Aiming, Broadcasting, Buckets, Channels, Credits, Duration, Hearers, Inside, Notice, Plane,
        Published, Scheme, Spread, Standing, Till, Web, mpsc, outlook, seen, stays, writes,
    };

    #[test]
    fn a_balance_says_for_how_long_it_lasts() {
        let says = |left, lasts: Option<u64>| {
            let credits = (Credits::new(left), Credits::new(5));
            writes(credits, lasts.map(Duration::from_secs))
        };
        let none = "takes no writes until more is paid";
        for left in [4, 5] {
            assert_eq!(says(left, Some(0)), none, "{left}");
        }
        assert_eq!(says(6, None), "takes writes until it used the rest");
        for (seconds, days) in [(172_799, 1), (172_800, 2)] {
            let wanted = format!("takes writes for {days} days if it makes none");
            assert_eq!(says(6, Some(seconds)), wanted);
        }
    }

    #[test]
    fn a_balance_says_when_what_nobody_pays_for_is_erased() {
        let cashier = oleaph_crypto::Principal::from_bytes(b"cat").unwrap();
        let till = Till::new(cashier, Prices::new(1, 1, 1));
        let erases = till.erasing_after(3);
        let says = |stands, second| outlook("waits".to_owned(), stands, second);
        let day = 86_400;
        let owing = Standing::Owing(day);
        for (second, days) in [(day, 3), (day + 1, 2), (4 * day, 0), (9 * day, 0)] {
            let wanted = format!("waits, and is erased in {days} days if it still owes then");
            assert_eq!(says((owing, erases), second), wanted, "{second}");
        }
        assert_eq!(says((Standing::Good, erases), day), "waits");
        assert_eq!(says((owing, till), day), "waits", "it is kept");
        let ended = says((Standing::Ended, till), day);
        assert_eq!(ended, "was not paid for, and is being erased");
    }

    #[test]
    fn a_queue_stays_while_its_node_is_reached_the_same_way() {
        let peer = |seed: u8, port: u16| {
            let key =
                oleaph_crypto::SigningKey::from_seed(oleaph_crypto::Algorithm::Ed25519, [seed; 32])
                    .verifying_key();
            oleaph_consensus::Peer::new(SocketAddr::from(([127, 0, 0, 1], port)), key)
        };
        let here = peer(1, 7001);
        assert!(stays(&here, Some(&peer(1, 7001))), "the same");
        assert!(!stays(&here, Some(&peer(1, 7002))), "moved");
        assert!(!stays(&here, Some(&peer(2, 7001))), "another key");
        assert!(!stays(&here, None), "no longer aimed at");
    }

    #[tokio::test]
    async fn what_apps_publish_spreads_to_each_node_aimed_at() {
        let secret = oleaph_crypto::NodeSecret::from_seed([3; 32]);
        let endpoint = oleaph_net::Endpoint::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &secret,
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        let spread = Spread::new(Plane::Apps, endpoint.transport());
        let (sender, mut receiver) = mpsc::channel(1);
        let peer = oleaph_consensus::Peer::new(
            SocketAddr::from(([127, 0, 0, 1], 7001)),
            secret.public_key(oleaph_crypto::KeyPurpose::Transport),
        );
        let _queued = spread
            .queues
            .lock()
            .unwrap()
            .insert(NodeId::new(2), (peer, sender));
        oleaph_http::Relay::relay(&spread, b"room", b"hi");
        let (plane, channel, message) = receiver.try_recv().unwrap();
        assert_eq!(plane, Plane::Apps);
        assert_eq!((&*channel, &*message), (&b"room"[..], &b"hi"[..]));
        oleaph_resp::Relay::relay(&spread, b"news", b"yo");
        let (_, redis, _) = receiver.try_recv().unwrap();
        assert_eq!(&*redis, b"news", "Redis clients' too");
    }

    #[test]
    fn one_node_is_believed_of_an_app_unless_a_committee_keeps_it() {
        let published = |namespace: u32| {
            let message = Published::new("room", oleaph_storage::Said::Text("hi".into()));
            Channels::told(
                NamespaceId::new(namespace),
                &"site".parse().unwrap(),
                &message,
            )
            .unwrap()
        };
        let hearers = Hearers::default();
        let committee = (1..=4).map(NodeId::new).collect();
        let shard = ShardId::new(40);
        let believed = [(shard, (NamespaceId::new(7), committee))].into();
        hearers.vouching.believe(believed);
        let (plain, _) = published(1);
        let (channel, message) = published(7);
        assert!(hearers.believes(&plain));
        assert!(!hearers.believes(&channel), "a committee's");
        assert!(!hearers.believes(b"no channel"));
        let noticed = Notice::new(shard, (1, 0)).on(&channel);
        let one = hearers.vouched(NodeId::new(1), &noticed, &message);
        assert_eq!(one, None);
        let two = hearers.vouched(NodeId::new(2), &noticed, &message);
        assert_eq!(two, Some(&*channel));
    }

    #[tokio::test]
    async fn apps_broadcast_to_every_node_but_their_own() {
        let secret = oleaph_crypto::NodeSecret::from_seed([4; 32]);
        let endpoint = oleaph_net::Endpoint::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &secret,
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        let hearers = Hearers::default();
        let broadcasting = Broadcasting::new(NodeId::new(1), endpoint.transport(), &hearers);
        let peer = |port: u16| {
            oleaph_consensus::Peer::new(
                SocketAddr::from(([127, 0, 0, 1], port)),
                secret.public_key(oleaph_crypto::KeyPurpose::Transport),
            )
        };
        broadcasting.aim(
            [
                (NodeId::new(1), peer(7001)),
                (NodeId::new(2), peer(7002)),
                (NodeId::new(3), peer(7003)),
            ]
            .into(),
        );
        let aimed: Vec<_> = broadcasting
            .spread
            .queues
            .lock()
            .unwrap()
            .keys()
            .copied()
            .collect();
        assert_eq!(aimed, [NodeId::new(2), NodeId::new(3)]);
    }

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

    /// A task that holds `listener`, as serving does, until it is
    /// stopped, and what hears once it let go of it.
    fn holding(
        listener: tokio::net::TcpListener,
    ) -> (
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let (told, let_go) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            // Dropped after the listener, as locals drop in reverse.
            let _told = told;
            let _held = listener;
            std::future::pending::<()>().await;
        });
        (task, let_go)
    }

    /// Whether connecting to `addr` is refused once the task that held
    /// its listener let go of it, as `let_go` hears.
    async fn refused_once(addr: SocketAddr, let_go: tokio::sync::oneshot::Receiver<()>) -> bool {
        // Nothing is ever sent: the channel closes as the task ends.
        let closed = tokio::time::timeout(Duration::from_secs(10), let_go).await;
        closed.is_ok() && tokio::net::TcpStream::connect(addr).await.is_err()
    }

    #[tokio::test]
    async fn serving_stops_once_dropped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (task, let_go) = holding(listener);
        let inside = Inside { task, addr };
        assert_eq!(inside.addr(), addr, "where it listens");
        assert!(
            tokio::net::TcpStream::connect(addr).await.is_ok(),
            "serving"
        );
        drop(inside);
        assert!(refused_once(addr, let_go).await, "stopped");
    }

    #[tokio::test]
    async fn answering_http_stops_once_dropped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (task, let_go) = holding(listener);
        let origin = format!("http://{addr}");
        let door = (Scheme::Http, addr);
        let web = Web { task, origin, door };
        assert_eq!(web.origin(), format!("http://{addr}"), "where it listens");
        assert_eq!(web.door(), door);
        drop(web);
        assert!(refused_once(addr, let_go).await, "stopped");
    }

    #[tokio::test]
    async fn answering_s3_stops_once_dropped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (task, let_go) = holding(listener);
        let buckets = Buckets { task, addr };
        assert_eq!(buckets.addr(), addr, "where it listens");
        drop(buckets);
        assert!(refused_once(addr, let_go).await, "stopped");
    }

    #[tokio::test]
    async fn aiming_stops_once_dropped() {
        let (held, let_go) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        drop(Aiming { task });
        assert!(
            tokio::time::timeout(Duration::from_secs(10), let_go)
                .await
                .is_ok_and(|ended| ended.is_err()),
            "stopped"
        );
    }
}
