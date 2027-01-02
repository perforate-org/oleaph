//! The node binary as a client of a cluster.
//!
//! It joins as an [`Entry`](oleaph_join::Entry) says, then runs a session, one transaction across
//! every shard its operations touch, from the command line ([`session`]),
//! or serves one space to Redis clients, answering RESP over TCP
//! ([`redis`]). A node serves Redis clients itself too ([`Inside`]).

pub mod chunks;
pub mod daemon;
mod doors;
mod faces;
pub(crate) mod gql;
pub mod installing;
pub mod keeping;
pub mod publishing;
pub mod tending;
pub mod watch;

pub(crate) use self::doors::Scheme;
use self::doors::{Names, Sealed, Words};
pub use doors::{Doors, Engine, Indexed, Sql};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::future::join_all;
use hyper::Request;
use oleaph_bft::{Bygone, Credits, Posted, Posting, Standing, Tenancy, Till, second_of};
use oleaph_charter::{Charter, Keeps};
use oleaph_client::{
    Across, Client, Controller, Coordinator, Direct, Faced, Reach, Shards as _, Time as _,
    Transacted, Unheard,
};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Ending, Principal, Word};
use oleaph_doors::Load;
use oleaph_doors::listening::Relay;
use oleaph_edge::Entrance;
use oleaph_http::{Channels, Door, Handed, Live, Views};
use oleaph_join::resolve;
use oleaph_live::Tidings;
use oleaph_logs::RequestId;
use oleaph_meta::{Assurance, SpaceName};
use oleaph_meta::{Gateway as Served, HostName};
use oleaph_net::{
    Gone, Hearing, Inbox, Near, Notice, Plane, Posts, Publisher, Quic, Running, Verdict, Vouching,
    Wall,
};
use oleaph_objects::Keys;
use oleaph_objects::s3::{Access, Gate, Keyring};
use oleaph_publish::Intake;
use oleaph_query::{Known, Queries, Room};
use oleaph_raft::Herald;
use oleaph_resp::{Cluster, Databases, Endpoint, Guard, OneSpace, Server, Topology, serve};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_statements::Statements;
use oleaph_storage::group::Slots;
use oleaph_storage::{
    Allowance, AppName, Bodies, Body, Candidate, Deadline, Delivery, Digest, Edition, Face, Person,
    Published, Reads, Release, Shown, Whereabouts,
};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use self::faces::{Lately, Named};
use self::publishing::Records;
use crate::NodeError;
use crate::args::archival::moment::Moment;
use crate::args::{Gateway, Guarding, Joining, Lodger, Lodges, Numbered, Op, Session};
use crate::complaints::complain;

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
    let mut txn = Coordinator::new(&client).begin(resolve(&client, joining.space()).await?);
    let mut steps = Vec::new();
    for (space, op) in session.ops() {
        steps.push((resolve(&client, space).await?, op));
    }
    // Leave the registry gives to mix the spaces the steps name.
    let named: BTreeSet<SpaceId> = steps.iter().map(|(space, _)| *space).collect();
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

/// Opens, moves, pays for or erases the space `lodger` names, which shares
/// its shard with others, and says so; or tells what is left of what was paid.
///
/// # Errors
///
/// When it cannot join the cluster, or the space is not opened, not
/// moved or not erased, as one whose name is another's.
pub async fn lodge(lodger: &Lodger) -> Result<String, NodeError> {
    let joining = lodger.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let (lodging, name) = (client.lodging(), joining.space());
    match lodger.lodges() {
        Lodges::Open => {
            let (_id, given) = lodging.open(name).await?;
            Ok(format!("ok: {given} is open"))
        }
        Lodges::OpenFor(owner) => {
            let given = lodging.open_for(name, owner).await?;
            Ok(format!("ok: {given} is open for {owner}"))
        }
        Lodges::Move(to) => {
            lodging.rehouse(name, to).await?;
            Ok(format!("ok: {name} is on {to}"))
        }
        Lodges::Reserve(to) => {
            lodging.reserve(name, to).await?;
            Ok(format!("ok: {name} has {to} to itself"))
        }
        Lodges::Found(new, beside) => {
            lodging.found_for(name, (new, beside)).await?;
            Ok(format!(
                "ok: {name} moves to {new} once the committee of {beside} founded it"
            ))
        }
        Lodges::Pay(paid) => {
            lodging.pay(name, paid).await?;
            Ok(format!("ok: {paid} credits were paid for {name} in all"))
        }
        Lodges::Balance => {
            let (shard, tenancy) = lodging.tenancy(name).await?;
            let till = till(joining.entry().charters(), shard)?;
            let second = second_of(Deadline::of(SystemTime::now()));
            Ok(balance(till, &tenancy, second))
        }
        Lodges::Erase => {
            lodging.erase(name).await?;
            Ok(format!("ok: {name} is erased"))
        }
        Lodges::Restore(at) => {
            lodging.recall(name, at.deadline()).await?;
            lodging.returned(name).await?;
            lodging.came(name).await?;
            let at = Moment::at(Bygone::begun(at.deadline()));
            // What it held until it moved is in the record too.
            let (_, tenancy) = lodging.tenancy(name).await?;
            let before = tenancy.trace().before().map_or_else(String::new, |before| {
                let before = Moment::at(before);
                format!("; to undo that, restore it --at {before}")
            });
            Ok(format!("ok: {name} is as it was at {at}{before}"))
        }
        Lodges::Keep => {
            lodging.keep(name).await?;
            Ok(format!("ok: {name} stays as it is"))
        }
    }
}

/// The seconds of a day.
const DAY: u64 = 24 * 60 * 60;

/// Where the spaces of `shard` pay for it, as the one of `charters` that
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

/// What a space of `tenancy` has left in `second`, where it pays at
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

/// What `writes` says of a space, or that it was erased or will be, as it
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

/// Whether a space takes writes that has so many credits `left` and keeps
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

/// Serves `joining`'s space to an AI as an MCP server, over standard
/// input and output, until standard input ends.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such space,
/// or standard input or output fails.
pub async fn mcp(joining: &Joining) -> Result<(), NodeError> {
    let (_endpoint, client) = joining.entry().join().await?;
    let space = resolve(&client, joining.space()).await?;
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    let served = oleaph_mcp::Served::new(Direct::new(&client), space);
    oleaph_mcp::serve(served, input, tokio::io::stdout()).await?;
    Ok(())
}

/// Serves `gateway`'s space to Redis clients until the process ends.
///
/// # Errors
///
/// When the gateway cannot join the cluster, the cluster has no such
/// space, or it cannot listen where it is asked to.
pub async fn redis(gateway: &Gateway) -> Result<(), NodeError> {
    // It reads the libraries `FUNCTION LOAD` loads.
    crate::speak_lua();
    let joining = gateway.joining();
    let (_endpoint, client) = joining.entry().join().await?;
    let space = resolve(&client, joining.space()).await?;
    let named = (0, joining.space().to_string());
    let (guard, renewing) = doors::guarded(gateway.guarding(), [named])?;
    let listener = TcpListener::bind(gateway.listen()).await?;
    let ready = format!(
        "serving {} to Redis clients at {}\n",
        joining.space().as_str(),
        listener.local_addr()?
    );
    let mut out = tokio::io::stdout();
    out.write_all(ready.as_bytes()).await?;
    out.flush().await?;
    let client = Arc::new(client);
    let tidings = Arc::new(Tidings::new(Arc::clone(&client))?);
    let keys = OneSpace::new(client, space).told_by(Arc::clone(&tidings));
    tokio::select! {
        () = serve(listener, Arc::new(Databases::new(keys)), (Arc::default(), guard)) => {}
        () = renewing.renew() => {}
        () = tidings.listen() => {}
    }
    Ok(())
}

/// How many times a node looks for the space it serves to Redis
/// clients, [`FIND_PAUSE`] apart, before it gives up: a cluster just
/// founded has no leader to ask for a moment.
const FINDS: u32 = 120;

/// How long a node waits before it looks for the space again.
const FIND_PAUSE: Duration = Duration::from_millis(500);

/// Serving the default space to Redis clients from inside a node.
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
    /// publish spread as `publishing` says. Besides the default space,
    /// database 0, they reach each `numbered` one by its number, as far as
    /// `guarding` lets them. What they ask is counted in `statements`.
    ///
    /// # Errors
    ///
    /// When the listener has no address, or the files that say whom it lets in
    /// are of no use.
    pub fn start(
        listener: TcpListener,
        client: (Client<Near, Wall>, Arc<Statements>),
        clustering: Option<Clustering>,
        (numbered, guarding): (Numbered, &Guarding),
        publishing: Publishing,
    ) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let more = numbered.iter();
        let more = more.map(|(number, name)| (number.get(), name.to_string()));
        let named = std::iter::once((0, SpaceName::default_name().to_string())).chain(more);
        let (guard, renewing) = doors::guarded(guarding, named)?;
        let task = tokio::spawn(async move {
            let serving = inside((listener, guard), client, clustering, numbered, publishing);
            let served = tokio::select! {
                served = serving => served,
                () = renewing.renew() => Ok(()),
            };
            if let Err(error) = served {
                // Nothing is left to tell when the node cannot write either.
                drop(complain(&format!("not serving Redis clients: {error}")).await);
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

/// Answers HTTP requests that call the apps spaces installed, from
/// inside a node, as [`oleaph_http`] says: what the node's own replicas
/// answer goes no further. It stops when dropped.
#[derive(Debug)]
pub struct Web {
    task: tokio::task::JoinHandle<()>,
    origin: String,
    door: (Scheme, SocketAddr),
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
        client: Arc<Client<Near, Wall>>,
        (serving, pages): (Serving, oleaph_http::Keeping),
        broadcasting: Arc<Broadcasting>,
    ) -> std::io::Result<Self> {
        let statements = Arc::clone(&serving.statements);
        let apps = Arc::new(Apps::new(Arc::clone(&client), serving));
        let live = {
            let known = move || Known::counting(Arc::clone(&statements));
            // They hold what it keeps.
            let apps = Arc::downgrade(&apps);
            Live::of(client, known, move |space, call| {
                let apps = apps.upgrade();
                apps.map_or_else(Reads::default, |apps| apps.reads(space, call))
            })?
        };
        let _first = apps.results.set(live.results());
        let (origin, door) = (doors.origin()?, doors.door()?);
        let (entrance, changing) = doors.opened(&apps)?;
        let looks = Arc::clone(&apps);
        let task = tokio::spawn(async move {
            tokio::select! {
                () = broadcasting.serve(entrance, apps, (pages, live.clone())) => {}
                () = live.listen() => {}
                () = changing => {}
                () = look(&looks.client, |_| {}) => {}
                () = looks.keep_faces() => {}
                () = broadcasting.believing(&looks.client) => {}
            }
        });
        Ok(Self { task, origin, door })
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

/// Answers S3 requests for the buckets of spaces, from inside a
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

/// The spaces a node's client reaches, opened by the access keys of
/// a keyring.
struct Keyholder {
    client: Arc<Client<Near, Wall>>,
    keyring: Keyring,
}

impl Gate for Keyholder {
    type Store<'gate> = Keys<'gate, Arc<Client<Near, Wall>>>;

    async fn access(&self, id: &str) -> Option<Access> {
        let keyed = self.keyring.get(id)?;
        named(&self.client, keyed.space())
            .await
            .map(|space| keyed.opens(space))
    }

    fn store(&self, space: SpaceId) -> Self::Store<'_> {
        Keys::of(&self.client, space)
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
    /// The spaces that anyone who reaches it may read, and how.
    open: BTreeSet<(Door, SpaceName)>,
    /// What answers the CI jobs that put versions of apps.
    intake: Intake<Records, oleaph_publish::Web>,
    /// Where it counts how it answers the requests for the apps' pages.
    views: Arc<Views>,
    /// Where it counts what statements it is asked.
    statements: Arc<Statements>,
    /// What sends the HTTP requests that apps await.
    outside: oleaph_http::Outside,
    /// What answers those who ask the database as its client does, if any may.
    remote: Option<Arc<oleaph_remote::Remote>>,
}

impl Serving {
    /// It checks the chains of callers with `trust`, serves apps at their
    /// own origins under `hosting` if given, and at the domains that the name
    /// server at `domains` says are theirs, if given, and lets anyone read the
    /// spaces `open` as it says. The publishers of `records` put versions of
    /// apps, by the keys that `services` fetches, and `sender` sends the requests that
    /// apps await. How it answers the requests for the apps' pages it counts in `views`.
    ///
    /// # Errors
    ///
    /// When what asks the name server, or what sends the requests of apps,
    /// cannot be made.
    pub fn new(
        trust: oleaph_crypto::Trust,
        (hosting, domains): (Option<oleaph_http::Hosting>, Option<SocketAddr>),
        open: BTreeSet<(Door, SpaceName)>,
        (records, services, sender): (Records, oleaph_publish::Web, oleaph_http::Sender),
        (views, statements): (Arc<Views>, Arc<Statements>),
    ) -> std::io::Result<Self> {
        Ok(Self {
            trust,
            hosting,
            names: domains.map(Names::told_by).transpose()?,
            open,
            intake: Intake::new(records, services),
            views,
            statements,
            outside: oleaph_http::Outside::new(sender),
            remote: None,
        })
    }

    /// The same, which answers the programs that hold any of the keys
    /// `clients` too, through `client` or by `way`, and the pages of users who ask of the
    /// spaces that are open to queries.
    #[must_use]
    pub fn programs(
        mut self,
        (client, way): (Client<oleaph_net::Way, Wall>, oleaph_net::Way),
        clients: &[oleaph_crypto::ResistantKey],
    ) -> Self {
        let open = self.open.iter();
        let open = open.filter(|(door, _)| *door == Door::Queries);
        let open: BTreeSet<_> = open.map(|(_, name)| name.clone()).collect();
        if !(clients.is_empty() && open.is_empty()) {
            let known = Known::counting(Arc::clone(&self.statements));
            let clients = clients.iter().cloned();
            let reached = (Arc::new(client), way);
            let remote = oleaph_remote::Remote::new(reached, known, clients, self.trust.clone());
            self.remote = Some(Arc::new(remote.opening(open)));
        }
        self
    }
}

/// The apps a node's client reaches, by the names of their spaces.
struct Apps {
    client: Arc<Client<Near, Wall>>,
    /// How it serves those who ask.
    serving: Serving,
    /// The catalogs its queries have read.
    known: Arc<Known>,
    /// How the body of each digest meets the web, once read: a body never
    /// changes, so neither does its face.
    faces: Mutex<BTreeMap<Digest, Faced>>,
    /// How the apps meet the web whose digests the registry does not tell.
    told: Lately<Faced>,
    /// Which version of an app some people get first.
    first: Lately<Option<Candidate>>,
    /// The words of apps on who signed in that count here.
    words: Words,
    /// What keeps the results of theirs that rest on several shards.
    results: OnceLock<Arc<dyn oleaph_client::Results>>,
}

/// Runs the queries that clients send this node, near the shards it leads.
#[derive(Debug)]
pub(crate) struct Runs {
    client: Client<Near, Wall>,
    /// The catalogs they have read.
    known: Arc<Known>,
}

impl Runs {
    /// Runs those sent to `server` as `client`, for as long as it is kept, and
    /// counts them in `statements`.
    pub(crate) fn on(
        server: &oleaph_net::Server,
        client: Client<Near, Wall>,
        statements: Arc<Statements>,
    ) -> Arc<Self> {
        let known = Arc::new(Known::counting(statements));
        let runs = Arc::new(Self { client, known });
        server.run_with(Arc::<Self>::downgrade(&runs));
        runs
    }

    /// The space that goes by `name`, if the cluster has one.
    pub(crate) async fn space(&self, name: &SpaceName) -> Option<SpaceId> {
        known(&self.client, name).await
    }

    /// What somebody asks this node, which shares with whoever else does.
    pub(crate) fn queries(&self) -> Queries<'_, Client<Near, Wall>> {
        Queries::knowing(&self.client, Arc::clone(&self.known))
            .in_room(Room::sharing(Load::from(None)))
    }
}

impl Running for Runs {
    fn run(
        self: Arc<Self>,
        queries: Vec<u8>,
        gone: Gone,
    ) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>> {
        Box::pin(async move {
            // Whoever asks is unknown here, so they share with this machine.
            self.queries().run_sent(&queries, gone).await
        })
    }
}

impl Apps {
    /// The apps `client` reaches, served as `serving` says.
    fn new(client: Arc<Client<Near, Wall>>, serving: Serving) -> Self {
        let known = Arc::new(Known::counting(Arc::clone(&serving.statements)));
        Self {
            client,
            serving,
            known,
            faces: Mutex::new(BTreeMap::new()),
            told: Lately::default(),
            first: Lately::default(),
            words: Words::default(),
            results: OnceLock::new(),
        }
    }

    /// Who answers `call` of an app of `space`, if it only reads.
    ///
    /// Only the shards of a Byzantine fault tolerant space tell of this:
    /// others' leaders answer alone.
    fn reads(&self, space: SpaceId, call: &oleaph_storage::Call) -> Reads {
        let told = |shown| self.told.get(&(space, shown), Wall::default().now());
        let reads = call.shown().and_then(told).map(|faced| faced.reads());
        reads.unwrap_or_default()
    }

    /// Records in a folder of a space that it reaches, sealed by `ring`.
    fn sealed(&self, place: (SpaceName, &str), ring: oleaph_seal::Keyring) -> Sealed {
        Sealed::new(Arc::clone(&self.client), place, ring)
    }

    /// How `app` meets the web, which its shards tell of.
    async fn ask_face(&self, app: Named) -> Option<Faced> {
        let now = Wall::default().now();
        let told = Direct::new(&self.client).face(app.0, &app.1).await;
        let (_digest, faced) = told.ok()?;
        self.told.tell(app, faced.clone(), now);
        Some(faced)
    }

    /// The version of `app` that some people get before everybody does, if any,
    /// which its shards tell of.
    async fn ask_candidate(&self, app: Named) -> Option<Candidate> {
        let now = Wall::default().now();
        let shards = Controller::new(&self.client);
        let kept = shards.versions(app.0, app.1.app()).await.ok()?;
        let candidate = kept.candidate();
        self.first.tell(app, candidate, now);
        candidate
    }

    /// How the body of `digest` meets the web, read with `allowance`: by its
    /// procedures while the body is not to be had.
    async fn read_face(&self, digest: Digest, allowance: Allowance) -> Faced {
        let known = self
            .faces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&digest)
            .cloned();
        if let Some(faced) = known {
            return faced.exchanging(allowance.bodies());
        }
        // Fetching the body, and compiling it, may take a while.
        let read = tokio::task::spawn_blocking(move || {
            let body = oleaph_storage::module(digest)?;
            let body = Body::new(digest, &body, allowance);
            Some(Faced::read(body, allowance.bodies()))
        })
        .await;
        // A body not to be had yet is read again by the next request.
        let Ok(Some(faced)) = read else {
            return Faced::new(Face::Procedures, allowance.bodies());
        };
        let _first = self
            .faces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(digest, faced.clone());
        faced
    }

    /// Asks the shards of the apps requests come for how they meet the web,
    /// and which version some people get first, again, every [`LOOK_EVERY`], for good.
    async fn keep_faces(&self) {
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            let now = Wall::default().now();
            // What was told of one whose shards do not answer lapses.
            let faces = self.told.wanted(now).into_iter();
            let faces = join_all(faces.map(|app| self.ask_face(app)));
            let candidates = self.first.wanted(now).into_iter();
            let candidates = join_all(candidates.map(|app| self.ask_candidate(app)));
            let _told = futures_util::join!(faces, candidates);
        }
    }
}

/// Has `client` learn the spaces and where their shards are again
/// every [`LOOK_EVERY`], for good, and `learned` what it learns each time.
async fn look<R: Reach>(client: &Client<R, Wall>, learned: impl Fn(&Client<R, Wall>)) {
    let mut every = tokio::time::interval(LOOK_EVERY);
    loop {
        let _at = every.tick().await;
        // A look that learned nothing new routes as before.
        let _learned = client.learn().await;
        learned(client);
    }
}

/// The space `client` knows by `name`, looking again if it knows
/// none, as one made since it last looked.
async fn named(client: &Client<Near, Wall>, name: &str) -> Option<SpaceId> {
    known(client, &name.parse().ok()?).await
}

/// The same, once its name is read.
async fn known(client: &Client<Near, Wall>, name: &SpaceName) -> Option<SpaceId> {
    match client.usable(name) {
        Some(id) => Some(id),
        None => client.resolve(name).await.ok(),
    }
}

impl oleaph_http::Apps for Apps {
    type Objects<'apps> = Keys<'apps, Arc<Client<Near, Wall>>>;

    fn trust(&self) -> &oleaph_crypto::Trust {
        &self.serving.trust
    }

    fn place(&self, space: SpaceId) -> Option<Whereabouts> {
        self.client.place(space)
    }

    async fn heard(&self, space: SpaceId, word: &Word) -> bool {
        let (taken, now) = ((space, word.digest()), Wall::default().now());
        let ends = Deadline::from_nanos(word.delegation().expiration());
        if ends.has_passed(now) {
            return false;
        }
        if self.words.has(&taken, now) {
            return true;
        }
        let counts = self.client.takes_word(space, word).await;
        if counts {
            self.words.note(taken, now);
        }
        counts
    }

    async fn ends(&self, space: SpaceId, word: &Word, ending: &Ending) -> bool {
        let ended = self.client.ends_word(space, word, ending).await;
        self.words.forget(&(space, word.digest()));
        ended
    }

    fn hosting(&self) -> Option<&oleaph_http::Hosting> {
        self.serving.hosting.as_ref()
    }

    fn views(&self) -> Option<&Views> {
        Some(&self.serving.views)
    }

    fn objects(&self, space: SpaceId) -> Self::Objects<'_> {
        Keys::of(&self.client, space)
    }

    async fn space(&self, name: &str) -> Option<SpaceId> {
        named(&self.client, name).await
    }

    async fn texts(&self, name: &str) -> Result<Vec<String>, oleaph_http::Untold> {
        match &self.serving.names {
            Some(names) => names.texts(name).await,
            None => Ok(Vec::new()),
        }
    }

    async fn face(&self, space: SpaceId, shown: &Shown) -> Faced {
        let unknown = Faced::new(Face::Procedures, Bodies::DEFAULT);
        let Some((editions, allowance)) = self.client.installed(space, shown.app()) else {
            // The registry tells of the apps of crash fault tolerant
            // spaces: the shards of others tell of theirs.
            let app = (space, shown.clone());
            if let Some(faced) = self.told.get(&app, Wall::default().now()) {
                return faced;
            }
            return self.ask_face(app).await.unwrap_or(unknown);
        };
        let Some(digest) = editions.shown(shown.edition()) else {
            return unknown;
        };
        let faced = self.read_face(digest, allowance).await;
        faced.paused(self.client.paused(space, shown.app()))
    }

    async fn candidate(&self, space: SpaceId, app: &AppName) -> Option<Candidate> {
        if let Some((kept, _)) = self.client.installed(space, app) {
            return kept.candidate();
        }
        // The shards of Byzantine fault tolerant spaces tell of theirs.
        let app = (space, app.clone().into());
        match self.first.get(&app, Wall::default().now()) {
            Some(told) => told,
            None => self.ask_candidate(app).await,
        }
    }

    async fn earlier(&self, space: SpaceId, app: &AppName) -> Vec<Edition> {
        let kept = match self.client.installed(space, app) {
            Some((kept, _)) => kept,
            // The shards of Byzantine fault tolerant spaces tell of theirs.
            None => match Controller::new(&self.client).versions(space, app).await {
                Ok(kept) => kept,
                Err(_) => return Vec::new(),
            },
        };
        kept.roles()
            .map(|(_, digest)| Edition::of(digest))
            .collect()
    }

    fn witness(&self, space: SpaceId) -> oleaph_http::Witness {
        if self.client.assurance(space) == Some(Assurance::Cft) {
            oleaph_http::Witness::Node
        } else {
            oleaph_http::Witness::Caller
        }
    }

    async fn standing(
        &self,
        (space, person): (SpaceId, Option<Person>),
        shown: &Shown,
        keys: Vec<Vec<u8>>,
    ) -> Result<oleaph_http::Standing, oleaph_client::Error> {
        let direct = Direct::new(&self.client);
        let installed = async {
            let given = match (shown.edition(), person) {
                (None, Some(person)) => {
                    let shards = Controller::new(&self.client);
                    let kept = shards.versions(space, shown.app()).await?;
                    kept.release(None, || person).map(Release::digest)
                }
                _ => None,
            };
            if let Some(digest) = given {
                return Ok(digest);
            }
            direct.face(space, shown).await.map(|(digest, _)| digest)
        };
        let (digest, values) = futures_util::try_join!(installed, direct.get_all(space, &keys))?;
        Ok(oleaph_http::Standing::new(digest, values))
    }

    async fn call(
        &self,
        space: SpaceId,
        call: oleaph_storage::Call,
    ) -> Result<oleaph_storage::Metered, oleaph_client::Error> {
        let reads = self.reads(space, &call);
        let (client, results) = (Arc::clone(&self.client), self.results.get().cloned());
        let calling = self.serving.outside.calling(|sending| async move {
            let direct = Direct::new(&client).keeping(results.as_ref());
            let direct = direct.fetching(Some(&sending));
            direct.run_metered(space, &call, reads).await
        });
        calling.await
    }

    async fn search(
        &self,
        space: SpaceId,
        search: oleaph_client::Search,
        quality: oleaph_client::Quality,
    ) -> Result<Vec<oleaph_client::Hit>, oleaph_client::Error> {
        Direct::new(&self.client)
            .search(space, &search, quality)
            .await
    }

    async fn ask(
        &self,
        space: SpaceId,
        question: String,
        quality: oleaph_client::Quality,
    ) -> Result<oleaph_client::Answered, oleaph_client::Error> {
        Direct::new(&self.client)
            .ask(space, &question, quality)
            .await
    }

    async fn program(
        &self,
        request: Request<oleaph_edge::Arriving>,
    ) -> Handed<oleaph_http::Flowing> {
        match &self.serving.remote {
            Some(remote) => remote.answer(request).await,
            None => Handed::Continue(request),
        }
    }

    async fn publish(&self, request: Request<oleaph_edge::Arriving>) -> Handed {
        if !request.uri().path().starts_with(oleaph_publish::PATH) {
            return Handed::Continue(request);
        }
        Handed::Break(self.serving.intake.answer(request).await)
    }

    fn is_open(&self, space: SpaceId, door: Door) -> bool {
        let mut open = self.serving.open.iter();
        open.any(|(opened, name)| *opened == door && self.client.space(name) == Some(space))
    }

    async fn query(
        &self,
        space: SpaceId,
        signed: Option<(Principal, Delivery)>,
        (query, request): (oleaph_query::json::Request, Option<RequestId>),
        room: Room,
    ) -> Result<oleaph_query::Answer, oleaph_query::Unanswered> {
        let queries = Queries::knowing(&self.client, Arc::clone(&self.known)).in_room(room);
        let queries = match signed {
            Some((caller, delivery)) => queries.signed(caller, delivery),
            None => queries.by(None),
        };
        let queries = queries.numbered(request);
        let asked = queries.ask(space, query.text().clone(), query.parameters());
        asked.await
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
    /// of `space`, led by the node its replica here follows, and the
    /// nodes that serve Redis clients.
    fn look(&self, client: &Client<Near, Wall>, space: SpaceId) -> Cluster {
        let leader = |shard: ShardId| {
            let replica = self.inbox.replica(shard)?;
            replica.status().leader()
        };
        seen(&self.me, &client.gateways(), client.shards(), space, leader)
    }
}

/// Where Redis clients reach `gateway`.
fn endpoint(gateway: &Served) -> Endpoint {
    let addr = gateway.addr();
    let named = |host: &HostName| Endpoint::named(addr, host.to_string());
    gateway.host().map_or_else(|| addr.into(), named)
}

/// The cluster as node `me` sees it, with `gateways` serving Redis clients:
/// the slots of each of `shards` of `space`, led by the node `leader`
/// names.
fn seen(
    me: &Served,
    gateways: &[Served],
    shards: Vec<Shard>,
    space: SpaceId,
    leader: impl Fn(ShardId) -> Option<NodeId>,
) -> Cluster {
    let mut cluster = Cluster::new(me.node().get(), endpoint(me));
    for gateway in gateways {
        cluster = cluster.gateway(gateway.node().get(), endpoint(gateway));
    }
    let shards = shards.into_iter().filter(|shard| shard.space() == space);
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

/// Serves the default space to Redis clients of `listener` that `guard` lets
/// in, as database 0, and each `numbered` one as its number, through `client`,
/// once the cluster names them, counted in `statements`, as a node of a Redis Cluster when
/// `clustering` says how to see it, with what they publish spread as
/// `publishing` says.
async fn inside(
    (listener, guard): (TcpListener, Guard),
    (client, statements): (Client<Near, Wall>, Arc<Statements>),
    clustering: Option<Clustering>,
    numbered: Numbered,
    publishing: Publishing,
) -> Result<(), NodeError> {
    let client = Arc::new(client);
    let first = SpaceName::default_name();
    let names: Vec<_> = std::iter::once(&first)
        .chain(numbered.iter().map(|(_, name)| name))
        .collect();
    let mut found = found(&client, &names).await?.into_iter();
    let space = found
        .next()
        .ok_or(oleaph_join::Error::NoSpace(first.clone()))?;
    publishing.aim(&client);
    let server = publishing.server();
    let topology = clustering
        .as_ref()
        .map(|clustering| Arc::new(Topology::new(clustering.look(&client, space))));
    let tidings = Arc::new(Tidings::new(Arc::clone(&client))?);
    let of = |id| {
        let keys = OneSpace::new(Arc::clone(&client), id);
        let keys = keys.told_by(Arc::clone(&tidings));
        keys.counted(Arc::clone(&statements))
    };
    let keys = of(space);
    let mut databases = Databases::new(match &topology {
        Some(topology) => keys.clustered(Arc::clone(topology)),
        None => keys,
    });
    for ((number, _), id) in numbered.iter().zip(found) {
        databases = databases.numbered(number, of(id));
    }
    let mut looks = tokio::time::interval(LOOK_EVERY);
    let look = async move {
        loop {
            let _at = looks.tick().await;
            // A look that learned nothing new shows the cluster as before.
            let _learned = client.learn().await;
            publishing.aim(&client);
            if let (Some(clustering), Some(topology)) = (&clustering, &topology) {
                topology.set(clustering.look(&client, space));
            }
        }
    };
    tokio::select! {
        () = serve(listener, Arc::new(databases), (server, guard)) => {}
        () = look => {}
        () = tidings.listen() => {}
    }
    Ok(())
}

/// The spaces named `names`, in their order, once `client` learned
/// them all, as it looks again [`FIND_PAUSE`] apart.
///
/// # Errors
///
/// When one is still unknown after [`FINDS`] looks, or `client` has no
/// charter of a BFT one.
async fn found(
    client: &Client<Near, Wall>,
    names: &[&SpaceName],
) -> Result<Vec<SpaceId>, NodeError> {
    let mut missed = NodeError::from(oleaph_join::Error::from(Unheard::Silent));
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

/// The spaces named `names`, in their order, as [`id`] finds each.
async fn ids(client: &Client<Near, Wall>, names: &[&SpaceName]) -> Result<Vec<SpaceId>, NodeError> {
    let mut ids = Vec::new();
    for name in names {
        ids.push(resolve(client, name).await?);
    }
    Ok(ids)
}

/// Applies `steps`, each an operation on a key of a space, to `txn`,
/// and shows each value read, one per line.
async fn apply(
    client: &Client<Quic, Wall>,
    txn: &mut Across<'_, Client<Quic, Wall>>,
    steps: &[(SpaceId, &Op)],
) -> Result<String, NodeError> {
    let mut shown = String::new();
    for (space, op) in steps {
        let space = *space;
        match op {
            Op::Get(key) => {
                let value = txn.get_in(space, key).await?;
                let value = value.map_or_else(
                    || "(none)".to_owned(),
                    |value| String::from_utf8_lossy(&value).into_owned(),
                );
                let _infallible = writeln!(shown, "{} = {value}", String::from_utf8_lossy(key));
            }
            Op::Put(key, value) => txn.put_in(space, key, value.clone()).await?,
            Op::Delete(key) => txn.delete_in(space, key).await?,
            Op::Search(query) => {
                let search = oleaph_client::Search::new(query.as_str(), SEARCHED);
                let declared = oleaph_client::Quality::Declared;
                for hit in Direct::new(client).search(space, &search, declared).await? {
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

/// What a node hears that the others publish.
///
/// What their Redis and `PostgreSQL` clients publish is for its own, and what
/// their apps publish for its apps' `WebSockets`. What comes before those who
/// listen do is dropped.
#[derive(Debug, Default)]
pub struct Hearers {
    redis: OnceLock<Arc<Server>>,
    apps: Arc<Attending<Channels>>,
    postgres: Arc<Attending<oleaph_postgres::Channels>>,
}

impl Hearers {
    /// Whether to believe one node alone of what is published on
    /// `channel`: unless a committee keeps its app's shards, for which one
    /// says nothing, or the node names a space by an id of its own.
    fn believes(&self, channel: &[u8]) -> bool {
        let vouching = &self.apps.vouching;
        Channels::space(channel).is_some_and(|space| !space.is_private() && !vouching.knows(space))
    }
}

/// Clients of one kind of a node, who listen on `channels` to what committees
/// tell too.
#[derive(Debug)]
struct Attending<C> {
    channels: OnceLock<Arc<C>>,
    /// Whom to believe of what is said on BFT shards.
    vouching: Vouching,
}

impl<C> Default for Attending<C> {
    fn default() -> Self {
        Self {
            channels: OnceLock::new(),
            vouching: Vouching::default(),
        }
    }
}

impl<C: Attends> Attending<C> {
    /// The space, and the channel of it, to hand `message` out on
    /// now, if enough members told by now, with `from`, that it was said
    /// there, as `noticed` says.
    fn vouched<'channel>(
        &self,
        from: NodeId,
        noticed: &'channel [u8],
        message: &[u8],
    ) -> Option<(SpaceId, &'channel [u8])> {
        let (notice, channel) = Notice::split(noticed)?;
        let told = (C::whose(channel)?, channel, message);
        match self.vouching.heard(from, &notice, told) {
            Verdict::Hand(space) => Some((space, channel)),
            Verdict::Keep => None,
        }
    }

    /// Hears from `from` that `message` was said as `noticed` says, and hands it
    /// out once enough members told it.
    fn hear(&self, from: NodeId, noticed: &[u8], message: &[u8]) {
        // Where nobody is served, it is nothing to anybody what others say.
        let Some(channels) = self.channels.get() else {
            return;
        };
        if let Some((space, channel)) = self.vouched(from, noticed, message) {
            channels.attend(space, channel, message);
        }
    }

    /// Hands out `message`, which this node's own replica says was said on
    /// `channel` of `space` as `notice` says.
    fn own(&self, notice: &Notice, (space, channel): (SpaceId, &[u8]), message: &[u8]) {
        if let Verdict::Hand(space) = self.vouching.own(notice, space)
            && let Some(channels) = self.channels.get()
        {
            channels.attend(space, channel, message);
        }
    }

    /// Believes the committees `client` believes from now on.
    fn believe(&self, client: &Client<Near, Wall>) {
        self.vouching.believe(client.committees());
    }

    /// The same every [`LOOK_EVERY`], for good, once `client` followed them on
    /// if someone else spoke for their shards.
    async fn believing(&self, client: &Client<Near, Wall>) {
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            if self.vouching.doubted() {
                client.learn_committees().await;
            }
            self.believe(client);
        }
    }
}

/// Channels on which clients hear what committees tell.
trait Attends: Send + Sync {
    /// The space of `channel`, as nodes name it to each other.
    fn whose(channel: &[u8]) -> Option<SpaceId>;

    /// Hands `message`, which the committee of `space` told on `channel`, to
    /// those who listen for it.
    fn attend(&self, space: SpaceId, channel: &[u8], message: &[u8]);
}

impl Attends for Channels {
    fn whose(channel: &[u8]) -> Option<SpaceId> {
        Self::space(channel)
    }

    fn attend(&self, space: SpaceId, channel: &[u8], message: &[u8]) {
        self.hear_of(space, channel, message);
    }
}

/// The channels of a space go as one: its transactions say on which each
/// notice is.
impl Attends for oleaph_postgres::Channels {
    fn whose(channel: &[u8]) -> Option<SpaceId> {
        let space = channel.try_into().ok()?;
        Some(SpaceId::new(u32::from_le_bytes(space)))
    }

    fn attend(&self, space: SpaceId, _channel: &[u8], message: &[u8]) {
        for bulletin in Posting::messages(message) {
            self.attend(space, bulletin);
        }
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
                let channels = self.apps.channels.get();
                if let (true, Some(channels)) = (self.believes(channel), channels) {
                    channels.hear(channel, message);
                }
            }
            Plane::Postgres => {
                if let Some(channels) = self.postgres.channels.get() {
                    channels.hear(channel, message);
                }
            }
            Plane::Committee => self.apps.hear(from, channel, message),
            Plane::Transactions => self.postgres.hear(from, channel, message),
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
    apps: Arc<Attending<Channels>>,
    /// The `PostgreSQL` clients of the node, who hear what the transactions of
    /// its BFT shards tell.
    postgres: Arc<Attending<oleaph_postgres::Channels>>,
}

impl Broadcasting {
    /// Broadcasting for node `me`, which reaches the others over `quic`
    /// and hears from them through `hearers`.
    #[must_use]
    pub fn new(me: NodeId, quic: Quic, hearers: &Hearers) -> Self {
        let spread = Arc::new(Spread::new(Plane::Apps, quic));
        let relay: Arc<dyn Relay> = Arc::<Spread>::clone(&spread);
        let channels = Arc::new(Channels::relaying(relay));
        let _first = hearers.apps.channels.set(Arc::clone(&channels));
        Self {
            me,
            channels,
            spread,
            apps: Arc::clone(&hearers.apps),
            postgres: Arc::clone(&hearers.postgres),
        }
    }

    /// Answers the HTTP requests of whoever comes in by `entrance` with
    /// the calls they ask `apps` for, their `WebSockets` on its channels, and
    /// their pages kept as `pages` says, and with what `live` keeps up to date.
    async fn serve(
        &self,
        entrance: Entrance,
        apps: Arc<Apps>,
        (pages, live): (oleaph_http::Keeping, Live),
    ) {
        let channels = Arc::clone(&self.channels);
        oleaph_http::serve_with(entrance, apps, (channels, pages, Some(live))).await;
    }

    /// Goes by what `client` learns of who keeps the spaces, to believe what
    /// their apps publish, and never returns.
    async fn believing(&self, client: &Client<Near, Wall>) {
        self.apps.believing(client).await;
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

    /// Spreads to every node of `peers` but this one: a node that serves
    /// no apps drops what it hears.
    fn aim(&self, peers: BTreeMap<NodeId, Peer>) {
        self.spread.aim_beside(self.me, peers);
    }
}

/// What apps publish as their calls apply, on the shards this node leads.
impl Herald for Broadcasting {
    fn herald(&self, space: SpaceId, app: &AppName, published: &Published) {
        self.channels.announce(space, app, published);
    }
}

/// What apps publish on the BFT shards this node keeps a replica of, and what
/// transactions tell there: it hands it to its own connections, as it applied
/// what said it, and tells every other node, which believes it once enough
/// members do.
impl Posts for Broadcasting {
    fn post(&self, notice: Notice, space: SpaceId, posted: &Posted) {
        let (plane, channel, message) = match posted.posting() {
            Posting::App(app, published) => {
                let Some((channel, message)) = Channels::told(space, app, published) else {
                    return;
                };
                self.apps.own(&notice, (space, &channel), &message);
                (Plane::Committee, channel, Cow::Owned(message))
            }
            Posting::Told(message) => {
                let channel = space.get().to_le_bytes().to_vec();
                self.postgres.own(&notice, (space, &channel), message);
                (Plane::Transactions, channel, Cow::Borrowed(message))
            }
        };
        // A part of a shard is named by a few bytes.
        if let Ok(channel) = notice.on(&channel) {
            self.spread.spread(plane, &channel, &message);
        }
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

    /// Spreads to every node of `peers` but `me` from now on.
    fn aim_beside(&self, me: NodeId, mut peers: BTreeMap<NodeId, Peer>) {
        let _me = peers.remove(&me);
        self.aim(peers);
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
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::SocketAddr;
    use std::sync::Arc;

    use oleaph_bft::Prices;
    use oleaph_client::{Client, Faced, Time as _};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{NodeSecret, Trust};
    use oleaph_logs::{Limits, Logs};
    use oleaph_meta::Gateway;
    use oleaph_net::{Endpoint, Store, Wall};
    use oleaph_raft::{Member, Settings};
    use oleaph_resp::Cluster;
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_statements::Statements;
    use oleaph_storage::group::{Slot, Slots};
    use oleaph_storage::{Bodies, Call, End, Face, Reads, Span};

    use super::Relay as _;
    use super::{
        Aiming, Apps, Broadcasting, Buckets, Channels, Credits, Duration, Hearers, Inside, Notice,
        Plane, Published, Records, Scheme, Serving, Spread, Standing, Till, Web, mpsc, outlook,
        seen, stays, writes,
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

    //= docs/shared-shards.md#charge-for-it
    //# `balance` shows how long is left.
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
    fn what_a_transaction_told_goes_to_those_who_listen_on_its_space() {
        use super::{Attending, Attends};

        #[derive(Debug, Default)]
        struct Heard(std::sync::Mutex<Vec<(SpaceId, Vec<u8>)>>);

        impl Attends for Heard {
            fn whose(channel: &[u8]) -> Option<SpaceId> {
                oleaph_postgres::Channels::whose(channel)
            }

            fn attend(&self, space: SpaceId, _channel: &[u8], message: &[u8]) {
                self.0.lock().unwrap().push((space, message.to_vec()));
            }
        }

        let (space, shard) = (SpaceId::new(300), ShardId::new(40));
        let channel = space.get().to_le_bytes();
        let noticed = Notice::new(shard, (1, 0)).on(&channel).unwrap();
        let attending = Attending::<Heard>::default();
        let whole = oleaph_client::Occupants::whole(space);
        let committee = (1..=4).map(NodeId::new).collect();
        attending
            .vouching
            .believe([(shard, (whole, committee))].into());
        attending.hear(NodeId::new(1), &noticed, b"before anybody is served");
        let channels = Arc::new(Heard::default());
        attending.channels.set(Arc::clone(&channels)).unwrap();
        attending.hear(NodeId::new(1), &noticed, b"x");
        assert!(channels.0.lock().unwrap().is_empty());
        attending.hear(NodeId::new(2), &noticed, b"x");
        assert_eq!(*channels.0.lock().unwrap(), [(space, b"x".to_vec())]);
        let own = Notice::new(shard, (2, 0));
        attending.own(&own, (space, &channel), b"y");
        attending.own(&own, (space, &channel), b"y");
        assert_eq!(channels.0.lock().unwrap().len(), 2, "once");
        assert_eq!(Heard::whose(b"abc"), None);
    }

    #[test]
    fn a_queue_stays_while_its_node_is_reached_the_same_way() {
        let peer = |seed: u8, port: u16| {
            let key = NodeSecret::from_seed([seed; 32]).transport_key();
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
        let secret = NodeSecret::from_seed([3; 32]);
        let endpoint = Endpoint::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &secret,
            BTreeMap::new(),
        )
        .unwrap();
        let spread = Spread::new(Plane::Apps, endpoint.transport());
        let (sender, mut receiver) = mpsc::channel(1);
        let peer = oleaph_consensus::Peer::new(
            SocketAddr::from(([127, 0, 0, 1], 7001)),
            secret.transport_key(),
        );
        let _queued = spread
            .queues
            .lock()
            .unwrap()
            .insert(NodeId::new(2), (peer, sender));
        spread.relay(b"room", b"hi");
        let (plane, channel, message) = receiver.try_recv().unwrap();
        assert_eq!(plane, Plane::Apps);
        assert_eq!((&*channel, &*message), (&b"room"[..], &b"hi"[..]));
        spread.relay(b"news", b"yo");
        let (_, redis, _) = receiver.try_recv().unwrap();
        assert_eq!(&*redis, b"news", "Redis clients' too");
    }

    #[test]
    fn one_node_is_believed_of_an_app_unless_a_committee_keeps_it() {
        let published = |space: u32| {
            let message = Published::new("room", oleaph_storage::Said::Text("hi".into()));
            Channels::told(SpaceId::new(space), &"site".parse().unwrap(), &message).unwrap()
        };
        let hearers = Hearers::default();
        let committee = (1..=4).map(NodeId::new).collect();
        let shard = ShardId::new(40);
        let ours = oleaph_client::Occupants::whole(SpaceId::new(7));
        let believed = [(shard, (ours, committee))].into();
        hearers.apps.vouching.believe(believed);
        let (plain, _) = published(1);
        let (channel, message) = published(7);
        assert!(hearers.believes(&plain));
        assert!(!hearers.believes(&channel), "a committee's");
        assert!(!hearers.believes(b"no channel"));
        let (own, _) = published(u32::MAX);
        assert!(!hearers.believes(&own), "an id of the other node's own");
        let noticed = Notice::new(shard, (1, 0)).on(&channel).unwrap();
        let one = hearers.apps.vouched(NodeId::new(1), &noticed, &message);
        assert_eq!(one, None);
        let two = hearers.apps.vouched(NodeId::new(2), &noticed, &message);
        assert_eq!(two, Some((SpaceId::new(7), &*channel)));
    }

    #[tokio::test]
    async fn an_app_is_read_as_its_shards_say_once_they_told() {
        let me = Member::new(NodeId::new(1), NodeSecret::from_seed([5; 32]));
        let any = SocketAddr::from(([127, 0, 0, 1], 0));
        let endpoint = Endpoint::bind(any, me.secret(), BTreeMap::new()).unwrap();
        let peer = me.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let (located, settings) = (me.at(peer.addr()), Settings::default());
        let quic = endpoint.transport();
        let store = Store::open(located, dir.path(), settings, quic.clone()).unwrap();
        let near = endpoint.serve(store.inbox()).unwrap().near(NodeId::new(1));
        let members = BTreeMap::from([(NodeId::new(1), peer)]);
        let client = Arc::new(Client::new(near, Wall::default(), members, 1));
        let records = Records::new(store.inbox(), quic, Arc::clone(&client));
        let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
        let statements = Arc::new(Statements::open(dir.path(), &logs).unwrap());
        let serving = Serving::new(
            Trust::keys_only(),
            (None, None),
            BTreeSet::new(),
            (
                records,
                oleaph_publish::Web::new().unwrap(),
                crate::chores::outcall::sender(None).unwrap(),
            ),
            (Arc::default(), statements),
        );
        let apps = Apps::new(client, serving.unwrap());

        let call = Call::app(
            "bank".parse().unwrap(),
            b"a".to_vec(),
            Vec::new(),
            Vec::new(),
        );
        let (space, shown) = (SpaceId::new(3), call.shown().unwrap());
        assert_eq!(apps.reads(space, &call), Reads::Agreed, "untold");
        let faced = Faced::new(Face::Procedures, Bodies::DEFAULT).read_by(Reads::OneNode);
        apps.told.tell((space, shown), faced, Wall::default().now());
        assert_eq!(apps.reads(space, &call), Reads::OneNode);
        let elsewhere = apps.reads(SpaceId::new(4), &call);
        assert_eq!(elsewhere, Reads::Agreed, "of another space");
    }

    #[tokio::test]
    async fn apps_broadcast_to_every_node_but_their_own() {
        let secret = NodeSecret::from_seed([4; 32]);
        let endpoint = Endpoint::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &secret,
            BTreeMap::new(),
        )
        .unwrap();
        let hearers = Hearers::default();
        let broadcasting = Broadcasting::new(NodeId::new(1), endpoint.transport(), &hearers);
        let peer = |port: u16| {
            oleaph_consensus::Peer::new(
                SocketAddr::from(([127, 0, 0, 1], port)),
                secret.transport_key(),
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
    fn a_gateway_sees_the_slots_of_its_space_s_shards_led_by_their_leaders() {
        let addr = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
        let one = Gateway::new(NodeId::new(1), addr(6391));
        let two = Gateway::new(NodeId::new(2), addr(6392)).called(Some("db".parse().unwrap()));
        let middle = Slot::new(8000).unwrap().start().to_vec();
        let (ours, theirs) = (SpaceId::new(1), SpaceId::new(2));
        let left = Span::new(Vec::new(), End::Before(middle.clone())).unwrap();
        let right = Span::new(middle, End::Unbounded).unwrap();
        let shards = vec![
            Shard::new(ours, ShardId::new(1), left.clone(), Epoch::ZERO),
            Shard::new(ours, ShardId::new(2), right.clone(), Epoch::ZERO),
            // Another space's shard, led by node 2, spans every slot.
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
            seen(&one, &[one.clone(), two], shards, ours, leader),
            Cluster::new(1, addr(6391))
                .gateway(2, oleaph_resp::Endpoint::named(addr(6392), "db".to_owned()))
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
