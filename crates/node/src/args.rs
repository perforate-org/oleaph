//! The command line.
//!
//! ```text
//! oleaph key <dir> [--consensus | --caller | --caller-key]
//! oleaph run --id <n> --dir <dir> --listen <addr> [--peer <n>=<addr>,<key>]... [--client <key>]... [--bft <charter>]... [--charter <charter>]... [--split-above <bytes>] [--split-above-in-pages <bytes>] [--split-busier <writes>,<reads>] [--metrics <addr>] [--redis <addr> [--redis-db <n>=<name>]... | --redis-cluster <addr>] [--http <addr> [--http-callers classical] [--http-apps <origin>]] [--s3 <addr> --s3-keys <file>] [--embedder <sha256>=<path>] [--judge <sha256>=<gguf> [--judge-server <program>]] [--awake <µs>] [--archive <dir>] [--found | --restore <backup> | --restore <archive> --at <moment>]
//! oleaph archive <dir>
//! oleaph client --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--namespace <name>] ((get <key> | put <key> <value> | del <key> | search <query>) [in <name>])...
//! oleaph apps --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--namespace <name>] <change>
//! oleaph redis --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--namespace <name>] [--listen <addr>]
//! oleaph worker <worker> --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--namespace <name>] --discord-token <file> [--discord <gateway>,<api>] -- <program> [<argument>]...
//! ```
//!
//! A client's operations run as one transaction, across every shard they
//! touch. Each names a key of the namespace its `in` names, or else of
//! `--namespace`, or else of `default`. Namespaces of different
//! assurances mix only where the meta shard gives them leave (the
//! console's `mix`).
//!
//! `search` stands outside the transaction: it shows the passages of a
//! searchable namespace that best match its query, one a line as
//! `<key> #<passage> <text>`, as each shard's leader finds them in the
//! index its node keeps.
//!
//! `oleaph apps` changes what a BFT namespace installs, `--namespace` or
//! else `default`, as one of the controllers its
//! [charter](crate::charter) names: it signs with its caller key. The
//! change is a line of the [console](crate::console)'s without the
//! namespace, such as `install <app> <file>`, `uninstall <app>` or
//! `writers apps`. A CFT namespace's are told at the console instead.
//!
//! `oleaph redis` joins the cluster as a client does, and serves the keys
//! of `--namespace`, or else of `default`, to Redis clients at
//! `--listen`, `127.0.0.1:6379` unless given: see [`oleaph_resp`]. It
//! writes to Byzantine fault tolerant shards as its own client, signing
//! with its caller key, so it is run by whoever owns the writes.
//!
//! `oleaph worker` runs a resident program, an unmodified Discord bot in
//! Node.js or Python, whose state a CFT namespace keeps under the name
//! `<worker>`: see [`oleaph_lenticel`]. Run it beside every node that may
//! run the program. One of them starts it; when that one dies, another
//! goes on within seconds, and each message is still handled. The bot's
//! token is in the file `--discord-token` names; the program itself never
//! sees it. `--discord` names another Discord, such as a simulated one.
//!
//! `--charter` names the [charter](crate::charter) of a BFT namespace, or
//! of the global registry. A client believes a BFT namespace's committee
//! only as its charter names it and as each committee since handed on, or
//! as the registry's committee proves it: what a `--peer` says of one is
//! only that it exists. With the registry's charter, a client also finds
//! namespaces by their names there: a BFT namespace at its shard's
//! committee, a CFT one at its operator's region meta. With a charter it
//! needs no `--peer`. See [`crate::charter::anchors::Anchors`].
//!
//! A node splits a shard it leads once the shard's state takes more than
//! `--split-above` bytes, [`Ceiling::DEFAULT`] unless given, or, for a
//! shard that keeps its keys in pages, `--split-above-in-pages` bytes,
//! [`Ceiling::PAGED`] unless given. While its replica leads the meta
//! shard, it also has a shard busier than `--split-busier` writes or reads
//! a second over ten seconds, [`Heat::DEFAULT`] unless given, split where
//! its requests would fall on both sides, once another node could take
//! half of it.
//!
//! `oleaph key` prints the node's transport key, or with `--consensus`
//! the key it signs BFT votes with, or with `--caller` the principal it
//! signs BFT ingress as, for a charter's `writer` lines, or with
//! `--caller-key` the key behind that principal, which names the node's
//! operator in the global registry (see [`crate::registration`]).
//!
//! `--bft` runs the node's replica of the BFT shard a
//! [charter](crate::charter) names. A node that serves clients from
//! inside starts from the same charters; `--charter` gives it those of
//! BFT namespaces it keeps no replica of.
//!
//! `--metrics` serves the node's metrics over HTTP, at `/metrics`.
//!
//! `--redis` serves the default namespace to Redis clients from inside
//! the node, as `oleaph redis` does from outside: what the node leads it
//! answers without a round through the network. `--redis-cluster`
//! serves it as a node of a Redis Cluster whose nodes are the cluster's
//! nodes that serve Redis clients: a client that names a key whose shard
//! another such node leads is sent there with `MOVED`. With `--redis`,
//! each `--redis-db` names the namespace a client reaches once it selects
//! database `n`, from 1 on: database 0 is the default namespace, and the
//! only one a node of a Redis Cluster serves, as in Redis Cluster.
//!
//! `--http` answers HTTP requests that call the apps namespaces
//! installed, from inside the node: see [`oleaph_http`]. A request that
//! names its caller checks out only when every key of the caller's chain
//! stands against a quantum computer, unless `--http-callers classical`
//! lets classical keys sign too, as the P-256 keys of most passkeys do.
//! `--http-apps <origin>` serves each app's handler at an origin of its
//! own, `<app>.<namespace>.<base>` below the origin
//! `<scheme>://<base>[:<port>]` ([`oleaph_http::Hosting`]), as
//! `http://localhost:8080` does with no DNS, and sends a browser that asks
//! for one at `/<namespace>/<app>/` there.
//!
//! `--s3` answers S3 requests for the buckets of namespaces, from inside
//! the node: see [`oleaph_objects::s3`]. `--s3-keys` names the file of the
//! access keys it takes, a key on each line, `<id> <namespace> <secret>`
//! ([`oleaph_objects::s3::Keyring`]), read when the node starts.
//!
//! `--embedder` embeds the passages of searchable namespaces, and the
//! queries that search them, with the model at `<path>`, once its bytes
//! hash to `<sha256>`, as `sha256sum` prints it. Unless given, search
//! matches words alone.
//!
//! `--judge` runs a judge beside the node, for searches that ask to be
//! judged ([`oleaph_client::Quality::Judged`]): llama.cpp's
//! `llama-server`, or `--judge-server`, serving the decision model at
//! `<gguf>` (a Clef-Flash-class model) on a local port, once its bytes
//! hash to `<sha256>`. The node starts it again whenever it stops, and
//! stops it as the node stops. Unless given, the node judges no search.
//!
//! `--awake` keeps a task that awaits a CFT replica's answer awake for
//! up to that many microseconds, while no other task awaits one, before
//! it sleeps (see [`Waiting::Awake`]). It saves a lone client's write a
//! wake-up for a core kept busy meanwhile: for a node with cores of its
//! own. Unless given, tasks sleep at once.
//!
//! `--restore` founds a new cluster from a backup the console's `backup`
//! wrote: the node holds every shard of it, as their only voter, and
//! other nodes join it as learners.
//!
//! `--archive` has the node send what the CFT shards it leads apply, and
//! images of them, to `<dir>`, which every node of the cluster names and
//! reaches ([`oleaph_raft::Archive`]). `--restore` with `--at` founds a new
//! cluster from such an archive, every shard as it was at `<moment>`, such
//! as `2026-12-23T15:00:00+09:00`; it archives, if at all, to another one.
//! `oleaph archive` shows which moments an archive gives back.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_crypto::{Callers, KeyPurpose, VerifyingKey, from_hex};
use oleaph_http::Hosting;
use oleaph_infer::ModelFile;
use oleaph_judge::Launch;
use oleaph_lenticel::WorkerName;
use oleaph_meta::NamespaceName;
use oleaph_raft::Rate;
use oleaph_raft::{NodeId, Peer, Waiting};
use oleaph_shard::{Ceiling, Reading};
use oleaph_storage::{End, Keeping, Medium, Span};

use crate::installation::Installation;
use crate::restore::Moment;

/// What the process was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Invocation {
    /// Create the node secret in a directory, if there is none, and print
    /// the public key of one purpose: the transport's or consensus's.
    Key(PathBuf, KeyPurpose),
    /// Create the node secret in a directory, if there is none, and print
    /// the principal the node signs BFT ingress as.
    Caller(PathBuf),
    /// Create an operator's secret in a file, if there is none, and print
    /// the pair of keys it signs registrations with.
    Operator(PathBuf),
    /// Sign a registration's statement, in hex as a node's console prints
    /// it, with the operator's secret in a file.
    OperatorSign(PathBuf, Vec<u8>),
    /// Show the moments the archive in a directory gives back.
    Archive(PathBuf),
    /// Run a replica.
    Run(Box<Settings>),
    /// Run operations on a cluster as a client.
    Client(Session),
    /// Change what a BFT namespace installs, as one of its controllers.
    Apps(Installing),
    /// Serve a namespace of a cluster to Redis clients.
    Redis(Gateway),
    /// Serve a namespace of a cluster to an AI as an MCP server, over
    /// standard input and output.
    Mcp(Joining),
    /// Run a resident program whose state a namespace of a cluster keeps.
    Worker(Working),
}

/// How a client joins a cluster: who it is, where it first asks, and the
/// namespace it works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joining {
    dir: PathBuf,
    peers: Vec<(NodeId, Peer)>,
    charters: Vec<PathBuf>,
    namespace: NamespaceName,
}

impl Joining {
    /// Where the client keeps its secret.
    #[must_use]
    pub const fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// The nodes it asks first where the shards are.
    #[must_use]
    pub fn peers(&self) -> &[(NodeId, Peer)] {
        &self.peers
    }

    /// The charters it starts from: of BFT namespaces, or of the global
    /// registry it finds namespaces in by name.
    #[must_use]
    pub fn charters(&self) -> &[PathBuf] {
        &self.charters
    }

    /// The namespace it works in, unless told another.
    #[must_use]
    pub const fn namespace(&self) -> &NamespaceName {
        &self.namespace
    }
}

/// The options of [`Joining`], read one at a time, as `client` and
/// `redis` share them.
#[derive(Debug, Default)]
struct Joins {
    dir: Option<PathBuf>,
    peers: Vec<(NodeId, Peer)>,
    charters: Vec<PathBuf>,
    namespace: Option<NamespaceName>,
}

/// Whether an argument was one of [`Joins`]'s options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    Taken,
    Other,
}

impl Joins {
    /// Takes `arg`, with its value from `args`, if it is one of the
    /// options.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg {
            "--dir" => self.dir = Some(PathBuf::from(value("--dir")?)),
            "--peer" => self.peers.push(read("--peer", &value("--peer")?, peer)?),
            "--namespace" => {
                self.namespace = Some(namespace("--namespace", &value("--namespace")?)?);
            }
            "--charter" => self.charters.push(PathBuf::from(value("--charter")?)),
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// The joining the options describe: a directory, and a peer or a
    /// charter.
    fn joining(self) -> Result<Joining, UsageError> {
        if self.peers.is_empty() && self.charters.is_empty() {
            return Err(UsageError::Missing("--peer"));
        }
        Ok(Joining {
            dir: self.dir.ok_or(UsageError::Missing("--dir"))?,
            peers: self.peers,
            charters: self.charters,
            namespace: self.namespace.unwrap_or_else(NamespaceName::default_name),
        })
    }
}

/// What a client does: how it joins its cluster, and the operations of
/// its transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    joining: Joining,
    ops: Vec<(Op, Option<NamespaceName>)>,
}

impl Session {
    /// How the client joins its cluster.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The operations, in order, each with the namespace whose key it
    /// names.
    pub fn ops(&self) -> impl Iterator<Item = (&NamespaceName, &Op)> {
        self.ops
            .iter()
            .map(|(op, within)| (within.as_ref().unwrap_or(&self.joining.namespace), op))
    }
}

/// What a controller changes of the apps of a namespace, and how it joins
/// the namespace's cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installing {
    joining: Joining,
    installation: Installation,
}

impl Installing {
    /// How the controller joins its cluster, and what it changes.
    #[must_use]
    pub fn into_parts(self) -> (Joining, Installation) {
        (self.joining, self.installation)
    }
}

/// A gateway that serves one namespace of a cluster to Redis clients:
/// how it joins the cluster, and where it listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    joining: Joining,
    listen: SocketAddr,
}

impl Gateway {
    /// Where Redis listens unless told otherwise: its own port, on this
    /// host alone.
    pub const DEFAULT_LISTEN: SocketAddr =
        SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 6379);

    /// How the gateway joins its cluster, and the namespace it serves.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// Where it takes Redis clients.
    #[must_use]
    pub const fn listen(&self) -> SocketAddr {
        self.listen
    }
}

/// A resident program, a Discord bot, and how it joins the cluster that
/// keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Working {
    joining: Joining,
    worker: WorkerName,
    token: PathBuf,
    discord: Option<Discord>,
    program: String,
    args: Vec<String>,
}

impl Working {
    /// How it joins its cluster, and the namespace that keeps its state.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The name its state is under.
    #[must_use]
    pub const fn worker(&self) -> &WorkerName {
        &self.worker
    }

    /// The file of the bot's token.
    #[must_use]
    pub fn token(&self) -> &Path {
        &self.token
    }

    /// The Discord it talks to, unless the real one.
    #[must_use]
    pub const fn discord(&self) -> Option<&Discord> {
        self.discord.as_ref()
    }

    /// The program, and its arguments.
    #[must_use]
    pub fn program(&self) -> (&str, &[String]) {
        (&self.program, &self.args)
    }
}

/// Where a Discord listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discord {
    gateway: String,
    api: String,
}

impl Discord {
    /// Reads `<gateway>,<api>`.
    fn read(text: &str) -> Option<Self> {
        let (gateway, api) = text.split_once(',')?;
        Some(Self {
            gateway: gateway.to_owned(),
            api: api.to_owned(),
        })
    }

    /// The URL of its Gateway.
    #[must_use]
    pub fn gateway(&self) -> &str {
        &self.gateway
    }

    /// The URL of its HTTP API.
    #[must_use]
    pub fn api(&self) -> &str {
        &self.api
    }
}

/// One operation of a client's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Op {
    /// Read a key.
    Get(Vec<u8>),
    /// Set a key.
    Put(Vec<u8>, Vec<u8>),
    /// Remove a key.
    Delete(Vec<u8>),
    /// Search a namespace's passages.
    Search(String),
}

/// How a replica runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    id: NodeId,
    dir: PathBuf,
    listen: SocketAddr,
    peers: Vec<(NodeId, Peer)>,
    clients: Vec<VerifyingKey>,
    charters: Vec<PathBuf>,
    trusted: Vec<PathBuf>,
    ceilings: Ceilings,
    metrics: Option<SocketAddr>,
    redis: Option<Redis>,
    http: Option<SocketAddr>,
    http_callers: Callers,
    http_apps: Option<Hosting>,
    s3: Option<S3>,
    embedder: Option<ModelFile>,
    judge: Option<Launch>,
    waiting: Waiting,
    archive: Option<PathBuf>,
    start: Start,
}

/// Where a node answers S3 requests, and the file of the access keys it
/// takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3 {
    addr: SocketAddr,
    keys: PathBuf,
}

impl S3 {
    /// Where it answers them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The file of the access keys it takes.
    #[must_use]
    pub fn keys(&self) -> &Path {
        &self.keys
    }

    /// What `--s3` (`addr`) and `--s3-keys` (`keys`) ask, given both or
    /// neither.
    fn of(addr: Option<SocketAddr>, keys: Option<PathBuf>) -> Result<Option<Self>, UsageError> {
        match (addr, keys) {
            (Some(addr), Some(keys)) => Ok(Some(Self { addr, keys })),
            (None, None) => Ok(None),
            (Some(_), None) => Err(UsageError::Without("--s3", "--s3-keys")),
            (None, Some(_)) => Err(UsageError::Without("--s3-keys", "--s3")),
        }
    }
}

/// How a node serves the default namespace to Redis clients.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Redis {
    /// As one Redis server, at this address: it forwards what other nodes
    /// lead. Its clients reach the default namespace as database 0, and
    /// these by the numbers they select.
    Alone(SocketAddr, Numbered),
    /// As a node of a Redis Cluster, at this address: it sends a client to
    /// the node that leads a key's shard.
    Cluster(SocketAddr),
}

impl Redis {
    /// Where it serves them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        match *self {
            Self::Alone(addr, _) | Self::Cluster(addr) => addr,
        }
    }
}

/// The namespaces Redis clients reach by the number of the database they
/// select, each from 1 on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Numbered(BTreeMap<NonZeroU32, NamespaceName>);

impl Numbered {
    /// Each number and the namespace it names, in order.
    pub fn iter(&self) -> impl Iterator<Item = (NonZeroU32, &NamespaceName)> {
        self.0.iter().map(|(number, name)| (*number, name))
    }

    /// Takes `<n>=<name>`, a number none named before.
    fn take(&mut self, text: &str) -> Option<()> {
        let (number, name) = text.split_once('=')?;
        let (number, name) = (number.parse().ok()?, name.parse().ok()?);
        match self.0.insert(number, name) {
            None => Some(()),
            Some(_) => None,
        }
    }
}

/// How a replica comes into its cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Start {
    /// Wait: the cluster exists, or another node founds it, and a leader
    /// adds this one. Also how a replica restarts.
    Wait,
    /// Found the cluster, with this node and its peers as voters.
    Found,
    /// Found the cluster from the backup in this directory, with this node
    /// as the only voter.
    Restore(PathBuf),
    /// Found the cluster from the archive in this directory, as it was at
    /// this moment, with this node as the only voter.
    Rewind(PathBuf, Moment),
}

impl Settings {
    /// The replica's id.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Where it keeps its secret, log and snapshot.
    #[must_use]
    pub const fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// Where the cluster's archive is, if it keeps one.
    #[must_use]
    pub fn archive(&self) -> Option<&Path> {
        self.archive.as_deref()
    }

    /// Where it listens.
    #[must_use]
    pub const fn listen(&self) -> SocketAddr {
        self.listen
    }

    /// The peers it trusts before it knows a membership.
    #[must_use]
    pub fn peers(&self) -> &[(NodeId, Peer)] {
        &self.peers
    }

    /// The keys of the clients it serves.
    #[must_use]
    pub fn clients(&self) -> &[VerifyingKey] {
        &self.clients
    }

    /// The charters of the BFT namespaces, or of the global registry, its
    /// clients start from besides those it holds a replica of.
    #[must_use]
    pub fn trusted(&self) -> &[PathBuf] {
        &self.trusted
    }

    /// The charters of the BFT shards it holds a replica of.
    #[must_use]
    pub fn charters(&self) -> &[PathBuf] {
        &self.charters
    }

    /// How large a shard it leads grows before it splits it.
    #[must_use]
    pub const fn ceilings(&self) -> Ceilings {
        self.ceilings
    }

    /// Where it serves its metrics, if anywhere.
    #[must_use]
    pub const fn metrics(&self) -> Option<SocketAddr> {
        self.metrics
    }

    /// How it serves the default namespace to Redis clients, if it does.
    #[must_use]
    pub const fn redis(&self) -> Option<&Redis> {
        self.redis.as_ref()
    }

    /// Where it answers HTTP requests that call apps, if it does.
    #[must_use]
    pub const fn http(&self) -> Option<SocketAddr> {
        self.http
    }

    /// Which algorithms the keys of the callers that sign HTTP requests
    /// may be of.
    #[must_use]
    pub const fn http_callers(&self) -> Callers {
        self.http_callers
    }

    /// Where it serves each app at an origin of its own, if it does.
    #[must_use]
    pub const fn http_apps(&self) -> Option<&Hosting> {
        self.http_apps.as_ref()
    }

    /// Where it answers S3 requests, and with which keys, if it does.
    #[must_use]
    pub const fn s3(&self) -> Option<&S3> {
        self.s3.as_ref()
    }

    /// The model that embeds passages and queries for search, if any.
    #[must_use]
    pub const fn embedder(&self) -> Option<&ModelFile> {
        self.embedder.as_ref()
    }

    /// How the node runs its judge, if it does.
    #[must_use]
    pub const fn judge(&self) -> Option<&Launch> {
        self.judge.as_ref()
    }

    /// How a task that awaits a CFT replica's answer waits.
    #[must_use]
    pub const fn waiting(&self) -> Waiting {
        self.waiting
    }

    /// How it comes into its cluster.
    #[must_use]
    pub const fn start(&self) -> &Start {
        &self.start
    }
}

/// What is wrong with the command line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UsageError {
    /// No command, or one this build does not know.
    #[error(
        "expected `key <dir> [--consensus | --caller | --caller-key]`, `run --id <n> --dir <dir> --listen <addr> ...`, `client --dir <dir> --peer ... <op>...`, `apps --dir <dir> --charter ... <change>`, `redis --dir <dir> --peer ... [--listen <addr>]` or `worker <worker> --dir <dir> --peer ... --discord-token <file> -- <program>`"
    )]
    Command,
    /// A client with nothing to do.
    #[error("a client needs at least one operation: get <key>, put <key> <value> or del <key>")]
    Nothing,
    /// An option this build does not know.
    #[error("unknown option {0}")]
    Option(String),
    /// An option without its value.
    #[error("{0} needs a value")]
    Missing(&'static str),
    /// An option without the other it goes with.
    #[error("{0} goes only with {1}")]
    Without(&'static str, &'static str),
    /// A value that does not parse.
    #[error("{option}: cannot read {value:?}")]
    Value {
        /// The option.
        option: &'static str,
        /// The value given.
        value: String,
    },
}

/// Reads the arguments after the program name.
///
/// # Errors
///
/// When they are not a valid command line.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Invocation, UsageError> {
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("key") => {
            let dir = args.next().ok_or(UsageError::Missing("key"))?;
            let invocation = match args.next().as_deref() {
                None => Invocation::Key(dir.into(), KeyPurpose::Transport),
                Some("--consensus") => Invocation::Key(dir.into(), KeyPurpose::Consensus),
                Some("--caller") => Invocation::Caller(dir.into()),
                Some("--caller-key") => Invocation::Key(dir.into(), KeyPurpose::Caller),
                Some(other) => return Err(UsageError::Option(other.to_owned())),
            };
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("operator") => {
            let invocation = match (args.next().as_deref(), args.next(), args.next()) {
                (Some("key"), Some(path), None) => Invocation::Operator(path.into()),
                (Some("sign"), Some(path), Some(statement)) => Invocation::OperatorSign(
                    path.into(),
                    read("operator sign", &statement, from_hex)?,
                ),
                _ => {
                    return Err(UsageError::Missing(
                        "operator key <secret> | sign <secret> <statement>",
                    ));
                }
            };
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("archive") => {
            let dir = args.next().ok_or(UsageError::Missing("archive"))?;
            let invocation = Invocation::Archive(dir.into());
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("run") => run(args).map(|settings| Invocation::Run(Box::new(settings))),
        Some("client") => client(args).map(Invocation::Client),
        Some("apps") => apps(args).map(Invocation::Apps),
        Some("redis") => redis(args).map(Invocation::Redis),
        Some("mcp") => mcp(args).map(Invocation::Mcp),
        Some("worker") => worker(args).map(Invocation::Worker),
        Some(_) | None => Err(UsageError::Command),
    }
}

fn run(mut args: impl Iterator<Item = String>) -> Result<Settings, UsageError> {
    let mut id = None;
    let mut dir = None;
    let mut listen = None;
    let mut peers = Vec::new();
    let mut clients = Vec::new();
    let mut charters = Vec::new();
    let mut trusted = Vec::new();
    let (mut memory, mut pages) = (Ceiling::DEFAULT, Ceiling::PAGED);
    let mut heat = Heat::DEFAULT;
    let mut metrics = None;
    let mut redis = None;
    let mut http = None;
    let mut http_callers = None;
    let mut http_apps = None;
    let (mut s3, mut s3_keys) = (None, None);
    let mut embedder = None;
    let (mut judge, mut judge_server) = (None, None);
    let mut numbered = Numbered::default();
    let mut waiting = Waiting::Asleep;
    let (mut archive, mut moment) = (None, None);
    let mut start = Start::Wait;
    while let Some(arg) = args.next() {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--id" => id = Some(read("--id", &value("--id")?, node_id)?),
            "--dir" => dir = Some(PathBuf::from(value("--dir")?)),
            "--listen" => listen = Some(read("--listen", &value("--listen")?, addr)?),
            "--peer" => peers.push(read("--peer", &value("--peer")?, peer)?),
            "--client" => clients.push(read("--client", &value("--client")?, key)?),
            "--bft" => charters.push(PathBuf::from(value("--bft")?)),
            "--charter" => trusted.push(PathBuf::from(value("--charter")?)),
            "--split-above" => {
                memory = read("--split-above", &value("--split-above")?, bytes)?;
            }
            "--split-above-in-pages" => {
                let option = "--split-above-in-pages";
                pages = read(option, &value(option)?, bytes)?;
            }
            "--split-busier" => heat = read("--split-busier", &value("--split-busier")?, busier)?,
            "--metrics" => metrics = Some(read("--metrics", &value("--metrics")?, addr)?),
            "--redis" => {
                let at = read("--redis", &value("--redis")?, addr)?;
                redis = Some(Redis::Alone(at, Numbered::default()));
            }
            "--redis-cluster" => {
                let option = "--redis-cluster";
                redis = Some(Redis::Cluster(read(option, &value(option)?, addr)?));
            }
            "--redis-db" => {
                let text = value("--redis-db")?;
                read("--redis-db", &text, |text| numbered.take(text))?;
            }
            "--http" => http = Some(read("--http", &value("--http")?, addr)?),
            "--http-callers" => {
                let option = "--http-callers";
                http_callers = Some(read(option, &value(option)?, callers)?);
            }
            "--http-apps" => http_apps = Some(read("--http-apps", &value("--http-apps")?, origin)?),
            "--s3" => s3 = Some(read("--s3", &value("--s3")?, addr)?),
            "--s3-keys" => s3_keys = Some(PathBuf::from(value("--s3-keys")?)),
            "--embedder" => embedder = Some(read("--embedder", &value("--embedder")?, model)?),
            "--judge" => judge = Some(read("--judge", &value("--judge")?, model)?),
            "--judge-server" => judge_server = Some(PathBuf::from(value("--judge-server")?)),
            "--awake" => waiting = read("--awake", &value("--awake")?, awake)?,
            "--archive" => archive = Some(PathBuf::from(value("--archive")?)),
            "--at" => moment = Some(read("--at", &value("--at")?, |text| text.parse().ok())?),
            "--found" => start = Start::Found,
            "--restore" => start = Start::Restore(PathBuf::from(value("--restore")?)),
            _ => return Err(UsageError::Option(arg)),
        }
    }
    let redis = match redis {
        Some(Redis::Alone(at, _)) => Some(Redis::Alone(at, numbered)),
        other if numbered == Numbered::default() => other,
        Some(Redis::Cluster(_)) | None => return Err(UsageError::Without("--redis-db", "--redis")),
    };
    let (http_callers, http_apps) = beside_http(http, http_callers, http_apps)?;
    Ok(Settings {
        id: id.ok_or(UsageError::Missing("--id"))?,
        dir: dir.ok_or(UsageError::Missing("--dir"))?,
        listen: listen.ok_or(UsageError::Missing("--listen"))?,
        peers,
        clients,
        charters,
        trusted,
        ceilings: Ceilings::new(memory, pages).heated(heat),
        metrics,
        redis,
        http,
        http_callers,
        http_apps,
        s3: S3::of(s3, s3_keys)?,
        embedder,
        judge: judged(judge, judge_server)?,
        waiting,
        archive,
        start: started(start, moment)?,
    })
}

/// How a node comes into its cluster as `start` says, as of `moment`,
/// which only a restored one takes.
fn started(start: Start, moment: Option<Moment>) -> Result<Start, UsageError> {
    match (start, moment) {
        (Start::Restore(from), Some(moment)) => Ok(Start::Rewind(from, moment)),
        (_, Some(_)) => Err(UsageError::Without("--at", "--restore")),
        (start, None) => Ok(start),
    }
}

/// How the node launches the judge of `model` with `server`, the default
/// one unless given, which means nothing without a model.
fn judged(model: Option<ModelFile>, server: Option<PathBuf>) -> Result<Option<Launch>, UsageError> {
    match (model, server) {
        (Some(model), server) => Ok(Some(Launch::new(
            server.unwrap_or_else(|| PathBuf::from(JUDGE_SERVER)),
            model,
        ))),
        (None, None) => Ok(None),
        (None, Some(_)) => Err(UsageError::Without("--judge-server", "--judge")),
    }
}

/// What `--http-callers` (`callers`) and `--http-apps` (`apps`) ask,
/// neither of which means anything without `--http` (`http`).
fn beside_http(
    http: Option<SocketAddr>,
    callers: Option<Callers>,
    apps: Option<Hosting>,
) -> Result<(Callers, Option<Hosting>), UsageError> {
    if http.is_none() {
        if callers.is_some() {
            return Err(UsageError::Without("--http-callers", "--http"));
        }
        if apps.is_some() {
            return Err(UsageError::Without("--http-apps", "--http"));
        }
    }
    Ok((callers.unwrap_or_default(), apps))
}

/// The origin under which each app has one of its own, as `text` names it.
fn origin(text: &str) -> Option<Hosting> {
    text.parse().ok()
}

/// The algorithms `text` lets callers' keys be of: `classical` lets any.
fn callers(text: &str) -> Option<Callers> {
    (text == "classical").then_some(Callers::AnyAlgorithm)
}

/// The program that serves a judge unless `--judge-server` names
/// another: llama.cpp's server, found on the path.
const JUDGE_SERVER: &str = "llama-server";

fn client(args: impl Iterator<Item = String>) -> Result<Session, UsageError> {
    let mut args = args.peekable();
    let mut joins = Joins::default();
    let mut ops = Vec::new();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        let op = match arg.as_str() {
            "get" => Op::Get(value("get")?.into_bytes()),
            "put" => {
                let key = value("put")?.into_bytes();
                Op::Put(key, value("put")?.into_bytes())
            }
            "del" => Op::Delete(value("del")?.into_bytes()),
            "search" => Op::Search(value("search")?),
            _ => return Err(UsageError::Option(arg)),
        };
        let within = match args.next_if(|next| next == "in") {
            Some(_) => Some(namespace(
                "in",
                &args.next().ok_or(UsageError::Missing("in"))?,
            )?),
            None => None,
        };
        ops.push((op, within));
    }
    let joining = joins.joining()?;
    if ops.is_empty() {
        return Err(UsageError::Nothing);
    }
    Ok(Session { joining, ops })
}

fn apps(mut args: impl Iterator<Item = String>) -> Result<Installing, UsageError> {
    let mut joins = Joins::default();
    while let Some(verb) = args.next() {
        if joins.take(&verb, &mut args)? == Taken::Taken {
            continue;
        }
        let words: Vec<String> = args.collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let installation = Installation::parse(&verb, &words).ok_or_else(|| {
            UsageError::Option([&[verb.as_str()], words.as_slice()].concat().join(" "))
        })?;
        return Ok(Installing {
            joining: joins.joining()?,
            installation,
        });
    }
    Err(UsageError::Missing("apps <change>"))
}

fn redis(mut args: impl Iterator<Item = String>) -> Result<Gateway, UsageError> {
    let mut joins = Joins::default();
    let mut listen = Gateway::DEFAULT_LISTEN;
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        match arg.as_str() {
            "--listen" => {
                let text = args.next().ok_or(UsageError::Missing("--listen"))?;
                listen = read("--listen", &text, addr)?;
            }
            _ => return Err(UsageError::Option(arg)),
        }
    }
    Ok(Gateway {
        joining: joins.joining()?,
        listen,
    })
}

fn mcp(mut args: impl Iterator<Item = String>) -> Result<Joining, UsageError> {
    let mut joins = Joins::default();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? != Taken::Taken {
            return Err(UsageError::Option(arg));
        }
    }
    joins.joining()
}

fn worker(mut args: impl Iterator<Item = String>) -> Result<Working, UsageError> {
    let name = args.next().ok_or(UsageError::Missing("worker"))?;
    let worker = read("worker", &name, |name| name.parse().ok())?;
    let mut joins = Joins::default();
    let (mut token, mut discord) = (None, None);
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--discord-token" => token = Some(PathBuf::from(value("--discord-token")?)),
            "--discord" => {
                discord = Some(read("--discord", &value("--discord")?, Discord::read)?);
            }
            "--" => break,
            _ => return Err(UsageError::Option(arg)),
        }
    }
    Ok(Working {
        joining: joins.joining()?,
        worker,
        token: token.ok_or(UsageError::Missing("--discord-token"))?,
        discord,
        program: args.next().ok_or(UsageError::Missing("--"))?,
        args: args.collect(),
    })
}

/// A namespace's name, the value of `option`.
fn namespace(option: &'static str, text: &str) -> Result<NamespaceName, UsageError> {
    read(option, text, |name| name.parse().ok())
}

fn read<T>(
    option: &'static str,
    value: &str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<T, UsageError> {
    parse(value).ok_or_else(|| UsageError::Value {
        option,
        value: value.to_owned(),
    })
}

/// A node id: a positive integer.
pub(crate) fn node_id(text: &str) -> Option<NodeId> {
    text.parse().ok().map(NodeId::new)
}

pub(crate) fn addr(text: &str) -> Option<SocketAddr> {
    text.parse().ok()
}

/// A ceiling: a positive number of bytes.
/// Microseconds to stay awake for.
fn awake(text: &str) -> Option<Waiting> {
    text.parse()
        .ok()
        .map(|micros| Waiting::Awake(Duration::from_micros(micros)))
}

/// `<writes>,<reads>`: a shard's heat, in requests a second.
fn busier(text: &str) -> Option<Heat> {
    let (writes, reads) = text.split_once(',')?;
    Some(Heat::new(writes.parse().ok()?, reads.parse().ok()?))
}

fn bytes(text: &str) -> Option<Ceiling> {
    text.parse().ok().map(Ceiling::new)
}

/// `<sha256>=<path>`.
fn model(text: &str) -> Option<ModelFile> {
    let (digest, path) = text.split_once('=')?;
    Some(ModelFile::new(path, digest.parse().ok()?))
}

/// `<id>=<addr>,<key>`.
fn peer(text: &str) -> Option<(NodeId, Peer)> {
    let (id, rest) = text.split_once('=')?;
    let (addr_text, key_text) = rest.split_once(',')?;
    Some((node_id(id)?, Peer::new(addr(addr_text)?, key(key_text)?)))
}

/// The span `start..end` or `start..` spells.
pub(crate) fn span(text: &str) -> Option<Span> {
    let (start, end) = text.split_once("..")?;
    let end = if end.is_empty() {
        End::Unbounded
    } else {
        End::Before(end.as_bytes().to_vec())
    };
    Span::new(start, end)
}

/// A key as `oleaph key` prints it: its algorithm's name, a colon and
/// the key in hex.
pub(crate) fn key(text: &str) -> Option<VerifyingKey> {
    text.parse().ok()
}

/// How busy a shard may be before it splits: writes or reads a second,
/// over the ten seconds a [`Rate`] averages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Heat {
    writes: NonZeroU64,
    reads: NonZeroU64,
}

impl Heat {
    /// 5000 writes or 20 000 reads a second: a leader applies about 50 000
    /// writes a second, so a shard this busy takes a tenth of what one
    /// leader can, and splitting it lets another leader take half.
    pub const DEFAULT: Self = match (NonZeroU64::new(5000), NonZeroU64::new(20_000)) {
        (Some(writes), Some(reads)) => Self { writes, reads },
        _ => Self {
            writes: NonZeroU64::MIN,
            reads: NonZeroU64::MIN,
        },
    };

    /// A shard splits at `writes` or `reads` a second.
    #[must_use]
    pub const fn new(writes: NonZeroU64, reads: NonZeroU64) -> Self {
        Self { writes, reads }
    }

    /// Whether a shard as busy as `rate` is busy enough to split.
    #[must_use]
    pub const fn reached(self, rate: Rate) -> bool {
        rate.writes() >= self.writes.get() || rate.reads() >= self.reads.get()
    }
}

impl Default for Heat {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The ceilings of CFT shards: how large one grows, by where it keeps
/// its keys, in memory or in pages, and how busy, before it splits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ceilings {
    memory: Ceiling,
    pages: Ceiling,
    heat: Heat,
}

impl Ceilings {
    /// [`Ceiling::DEFAULT`] in memory, [`Ceiling::PAGED`] in pages, and
    /// [`Heat::DEFAULT`].
    pub const DEFAULT: Self = Self {
        memory: Ceiling::DEFAULT,
        pages: Ceiling::PAGED,
        heat: Heat::DEFAULT,
    };

    /// `memory` for shards that keep their keys in memory, `pages` for
    /// those that keep them in pages.
    #[must_use]
    pub const fn new(memory: Ceiling, pages: Ceiling) -> Self {
        Self {
            memory,
            pages,
            heat: Heat::DEFAULT,
        }
    }

    /// These ceilings, with a shard splitting once it is busier than
    /// `heat`.
    #[must_use]
    pub const fn heated(self, heat: Heat) -> Self {
        Self { heat, ..self }
    }

    /// How busy a shard gets before it may split, once another node could
    /// take half of it.
    #[must_use]
    pub const fn heat(self) -> Heat {
        self.heat
    }

    /// The ceiling of a shard that keeps its keys as `keeping` says.
    #[must_use]
    pub const fn of(self, keeping: Keeping) -> Ceiling {
        match keeping {
            Keeping::InPages => self.pages,
            Keeping::InMemory | _ => self.memory,
        }
    }

    /// Where a shard whose state is `reading` should split, as
    /// [`Ceiling::split_point`] says under the ceiling of where it keeps its
    /// keys.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn split_point<M: Medium>(
        self,
        reading: Reading<'_, M>,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        self.of(reading.kv().keeping()).split_point(reading)
    }
}

impl Default for Ceilings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use crate::installation::Installation;
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_meta::NamespaceName;
    use oleaph_raft::{NodeId, Waiting};

    use std::num::NonZeroU64;

    use oleaph_raft::Rate;
    use oleaph_shard::{Ceiling, Reading, ShardState};

    use oleaph_storage::{Command, Keeping, Sure as _, Version, WriteBatch};
    use oleaph_storage::{End, Span};

    use super::{
        Ceilings, Gateway, Heat, Invocation, Numbered, Op, Redis, S3, Start, UsageError, key,
        parse, span,
    };

    fn ceiling(bytes: u64) -> Ceiling {
        Ceiling::new(NonZeroU64::new(bytes).unwrap())
    }

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_shard_is_busy_enough_to_split_by_writes_or_by_reads() {
        let heat = Heat::new(NonZeroU64::new(32).unwrap(), NonZeroU64::new(1000).unwrap());
        assert!(heat.reached(Rate::new(0, 32, 0)), "writes");
        assert!(!heat.reached(Rate::new(999, 31, 0)), "not busy enough");
        assert!(heat.reached(Rate::new(1000, 0, 0)), "reads");
        assert_eq!(
            Heat::default(),
            Heat::new(
                NonZeroU64::new(5000).unwrap(),
                NonZeroU64::new(20_000).unwrap()
            )
        );
    }

    #[test]
    fn spans_run_from_a_start_to_an_end_or_the_last_key() {
        assert_eq!(
            span("a..m"),
            Span::new("a", End::Before(b"m".to_vec())),
            "bounded"
        );
        assert_eq!(
            span("..m"),
            Span::new("", End::Before(b"m".to_vec())),
            "from the first"
        );
        assert_eq!(span("a.."), Span::new("a", End::Unbounded), "to the last");
        assert_eq!(span("m..a"), None, "empty");
        assert_eq!(span("a"), None, "no dots");
    }

    #[test]
    fn keys_read_back_as_they_print() {
        let public = NodeSecret::from_seed([3; 32]).public_key(KeyPurpose::Transport);
        assert_eq!(key(&public.to_string()), Some(public.clone()), "roundtrip");
        let text = public.to_string();
        let short: String = text.chars().take(62).collect();
        assert_eq!(key(&short), None, "short");
        assert_eq!(key(&format!("{text}0")), None, "long");
        assert_eq!(key(&format!("{short}zz")), None, "not hex");
        assert_eq!(
            key(&format!("02{}", "0".repeat(62))),
            None,
            "not a curve point"
        );
    }

    #[test]
    fn a_node_serves_redis_clients_as_a_node_of_a_redis_cluster() {
        let Ok(Invocation::Run(settings)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --redis-cluster 127.0.0.1:7000",
        )) else {
            panic!("parses");
        };
        let redis = settings.redis().unwrap();
        assert_eq!(redis, &Redis::Cluster("127.0.0.1:7000".parse().unwrap()));
        assert_eq!(redis.addr().port(), 7000);
        assert!(matches!(
            parse(args("run --id 4 --dir d --listen [::1]:1 --redis-cluster")),
            Err(UsageError::Missing("--redis-cluster"))
        ));
    }

    #[test]
    fn a_node_answers_s3_requests_with_the_keys_of_a_file() {
        let Ok(Invocation::Run(settings)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --s3 127.0.0.1:9000 --s3-keys keys",
        )) else {
            panic!("parses");
        };
        let s3 = settings.s3();
        assert_eq!(s3.map(S3::addr), Some("127.0.0.1:9000".parse().unwrap()));
        assert_eq!(s3.map(S3::keys), Some(Path::new("keys")));
        let Ok(Invocation::Run(without)) = parse(args("run --id 4 --dir d --listen [::1]:1"))
        else {
            panic!("parses");
        };
        assert_eq!(without.s3(), None, "none unless asked");
        assert_eq!(
            parse(args(
                "run --id 4 --dir d --listen [::1]:1 --s3 127.0.0.1:9000"
            )),
            Err(UsageError::Without("--s3", "--s3-keys"))
        );
        assert_eq!(
            parse(args("run --id 4 --dir d --listen [::1]:1 --s3-keys keys")),
            Err(UsageError::Without("--s3-keys", "--s3"))
        );
    }

    #[test]
    fn a_node_answers_http_requests_that_call_apps() {
        let Ok(Invocation::Run(settings)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080",
        )) else {
            panic!("parses");
        };
        assert_eq!(settings.http(), Some("127.0.0.1:8080".parse().unwrap()));
        let Ok(Invocation::Run(without)) = parse(args("run --id 4 --dir d --listen [::1]:1"))
        else {
            panic!("parses");
        };
        assert_eq!(without.http(), None, "none unless asked");
        assert_eq!(settings.http_callers(), oleaph_crypto::Callers::PostQuantum);
        let Ok(Invocation::Run(classical)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080 --http-callers classical",
        )) else {
            panic!("parses");
        };
        assert_eq!(
            classical.http_callers(),
            oleaph_crypto::Callers::AnyAlgorithm
        );
        assert_eq!(
            parse(args(
                "run --id 4 --dir d --listen [::1]:1 --http-callers classical"
            )),
            Err(UsageError::Without("--http-callers", "--http"))
        );
        assert!(matches!(
            parse(args(
                "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080 --http-callers any"
            )),
            Err(UsageError::Value { .. })
        ));
        assert!(matches!(
            parse(args("run --id 4 --dir d --listen [::1]:1 --http here")),
            Err(UsageError::Value { .. })
        ));
    }

    #[test]
    fn a_node_gives_each_app_an_origin_under_the_one_it_is_told() {
        let Ok(Invocation::Run(settings)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080 --http-apps https://apps.example",
        )) else {
            panic!("parses");
        };
        assert_eq!(
            settings.http_apps().map(ToString::to_string).as_deref(),
            Some("https://apps.example")
        );
        let Ok(Invocation::Run(without)) = parse(args(
            "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080",
        )) else {
            panic!("parses");
        };
        assert!(without.http_apps().is_none(), "none unless asked");
        assert_eq!(
            parse(args(
                "run --id 4 --dir d --listen [::1]:1 --http-apps https://apps.example"
            )),
            Err(UsageError::Without("--http-apps", "--http"))
        );
        assert!(matches!(
            parse(args(
                "run --id 4 --dir d --listen [::1]:1 --http 127.0.0.1:8080 --http-apps apps.example"
            )),
            Err(UsageError::Value { .. })
        ));
    }

    #[test]
    fn a_node_embeds_with_the_model_its_digest_names() {
        let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
        let Ok(Invocation::Run(settings)) = parse(args(&format!(
            "run --id 4 --dir d --listen [::1]:1 --embedder {digest}=models/tiny.glevemb1"
        ))) else {
            panic!("parses");
        };
        let model = settings.embedder().unwrap();
        assert_eq!(model.path(), Path::new("models/tiny.glevemb1"));
        assert_eq!(model.digest().to_string(), digest);
        let Ok(Invocation::Run(without)) = parse(args("run --id 4 --dir d --listen [::1]:1"))
        else {
            panic!("parses");
        };
        assert_eq!(without.embedder(), None, "none unless asked");
        for wrong in ["models/tiny.glevemb1", "abc=models/tiny.glevemb1"] {
            assert!(matches!(
                parse(args(&format!(
                    "run --id 4 --dir d --listen [::1]:1 --embedder {wrong}"
                ))),
                Err(UsageError::Value { .. })
            ));
        }
    }

    #[test]
    fn a_node_judges_with_the_model_its_digest_names() {
        let digest = "cc27f9e8d85cdf83bc01aa443c348ab1d15278e8e0a2d1b2e765dc9f027844c5";
        let model = || oleaph_infer::ModelFile::new("models/clef.gguf", digest.parse().unwrap());
        let run = "run --id 4 --dir d --listen [::1]:1";
        let Ok(Invocation::Run(settings)) =
            parse(args(&format!("{run} --judge {digest}=models/clef.gguf")))
        else {
            panic!("parses");
        };
        assert_eq!(
            settings.judge(),
            Some(&oleaph_judge::Launch::new("llama-server", model())),
            "llama.cpp's server unless named"
        );
        let Ok(Invocation::Run(named)) = parse(args(&format!(
            "{run} --judge-server /opt/llama/server --judge {digest}=models/clef.gguf"
        ))) else {
            panic!("parses");
        };
        assert_eq!(
            named.judge(),
            Some(&oleaph_judge::Launch::new("/opt/llama/server", model()))
        );
        let Ok(Invocation::Run(without)) = parse(args(run)) else {
            panic!("parses");
        };
        assert_eq!(without.judge(), None, "none unless asked");
        assert_eq!(
            parse(args(&format!("{run} --judge-server llama-server"))),
            Err(UsageError::Without("--judge-server", "--judge")),
            "a server for no model"
        );
        assert!(matches!(
            parse(args(&format!("{run} --judge models/clef.gguf"))),
            Err(UsageError::Value { .. })
        ));
    }

    #[test]
    fn a_node_serves_namespaces_as_numbered_databases() {
        let whole = "run --id 4 --dir d --listen [::1]:1 --redis-db 3=cache --redis 127.0.0.1:7000 --redis-db 1=games";
        let Ok(Invocation::Run(settings)) = parse(args(whole)) else {
            panic!("parses");
        };
        let Some(Redis::Alone(at, numbered)) = settings.redis() else {
            panic!("alone");
        };
        assert_eq!(at.port(), 7000);
        let numbered: Vec<_> = numbered
            .iter()
            .map(|(number, name)| (number.get(), name.as_str()))
            .collect();
        assert_eq!(numbered, [(1, "games"), (3, "cache")]);
        let refused = [
            ("--redis 127.0.0.1:1 --redis-db 0=cache", "0=cache"),
            ("--redis 127.0.0.1:1 --redis-db cache", "cache"),
            ("--redis 127.0.0.1:1 --redis-db 1=a --redis-db 1=b", "1=b"),
        ];
        for (options, value) in refused {
            let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
            assert!(
                matches!(
                    parse(args(&line)),
                    Err(UsageError::Value { option: "--redis-db", value: given }) if given == value
                ),
                "{options}"
            );
        }
        for options in [
            "--redis-db 1=a",
            "--redis-cluster 127.0.0.1:1 --redis-db 1=a",
        ] {
            let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
            assert!(
                matches!(
                    parse(args(&line)),
                    Err(UsageError::Without("--redis-db", "--redis"))
                ),
                "{options}"
            );
        }
    }

    #[test]
    fn a_run_line_parses() {
        let peer_key = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
        let client_key = NodeSecret::from_seed([5; 32]).public_key(KeyPurpose::Transport);
        let line = format!(
            "run --id 1 --dir n1 --listen 127.0.0.1:7001 --peer 2=127.0.0.1:7002,{peer_key} --client {client_key} --bft s40 --charter s50 --bft s41 --split-above 4096 --split-above-in-pages 8192 --split-busier 10,20 --metrics 127.0.0.1:9100 --redis 127.0.0.1:6379 --awake 100 --found"
        );
        let Ok(Invocation::Run(settings)) = parse(args(&line)) else {
            panic!("parses");
        };
        assert_eq!(settings.id(), NodeId::new(1), "id");
        assert_eq!(settings.dir().to_str(), Some("n1"), "dir");
        assert_eq!(settings.listen().port(), 7001, "listen");
        assert_eq!(settings.start(), &Start::Found, "found");
        let [(id, peer)] = settings.peers() else {
            panic!("one peer");
        };
        assert_eq!(*id, NodeId::new(2), "peer id");
        assert_eq!(peer.addr().port(), 7002, "peer addr");
        assert_eq!(peer.key(), &peer_key, "peer key");
        assert_eq!(settings.clients(), [client_key], "client");
        assert_eq!(
            settings.charters(),
            [PathBuf::from("s40"), PathBuf::from("s41")],
            "charters"
        );
        assert_eq!(settings.trusted(), [PathBuf::from("s50")], "trusted");
        assert_eq!(
            settings.ceilings(),
            Ceilings::new(ceiling(4096), ceiling(8192)).heated(Heat::new(
                NonZeroU64::new(10).unwrap(),
                NonZeroU64::new(20).unwrap()
            )),
            "ceilings"
        );
        assert_eq!(
            settings.metrics().map(|addr| addr.port()),
            Some(9100),
            "metrics"
        );
        assert_eq!(
            settings.redis(),
            Some(&Redis::Alone(
                "127.0.0.1:6379".parse().unwrap(),
                Numbered::default()
            )),
            "redis"
        );
        assert_eq!(
            settings.waiting(),
            Waiting::Awake(Duration::from_micros(100)),
            "awake"
        );
        let Ok(Invocation::Run(waiting)) = parse(args("run --id 4 --dir d --listen [::1]:1"))
        else {
            panic!("parses");
        };
        assert_eq!(waiting.start(), &Start::Wait, "waits by default");
        assert_eq!(waiting.waiting(), Waiting::Asleep, "sleeps by default");
        let Ok(Invocation::Run(restoring)) =
            parse(args("run --id 4 --dir d --listen [::1]:1 --restore b"))
        else {
            panic!("parses");
        };
        assert_eq!(
            restoring.start(),
            &Start::Restore("b".into()),
            "restores a backup"
        );
        let rewind =
            "run --id 4 --dir d --listen [::1]:1 --at 1970-01-01T00:00Z --restore b --archive c";
        let Ok(Invocation::Run(rewinding)) = parse(args(rewind)) else {
            panic!("parses");
        };
        let epoch = "1970-01-01T00:00Z".parse().unwrap();
        assert_eq!(rewinding.start(), &Start::Rewind("b".into(), epoch));
        assert_eq!(rewinding.archive(), Some(Path::new("c")));
        assert_eq!(waiting.archive(), None, "keeps none by default");
        assert!(waiting.peers().is_empty(), "no peers");
        assert!(waiting.clients().is_empty(), "no clients");
        assert!(waiting.charters().is_empty(), "no BFT shards");
        assert_eq!(
            waiting.ceilings(),
            Ceilings::DEFAULT,
            "the default ceilings"
        );
        assert_eq!(waiting.metrics(), None, "no metrics");
        assert_eq!(waiting.redis(), None, "no Redis clients");
    }

    #[test]
    fn a_client_with_a_charter_needs_no_peer() {
        let line = "client --dir c --charter r --charter s get a";
        let Ok(Invocation::Client(found)) = parse(args(line)) else {
            panic!("parses");
        };
        assert_eq!(
            (found.joining().peers().len(), found.joining().charters()),
            (0, [PathBuf::from("r"), PathBuf::from("s")].as_slice()),
            "charters and no peer"
        );
    }

    #[test]
    fn a_client_line_parses() {
        let peer_key = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
        let line = format!("client --dir c --peer 2=127.0.0.1:7002,{peer_key} get a put b 1 del c");
        let Ok(Invocation::Client(session)) = parse(args(&line)) else {
            panic!("parses");
        };
        assert_eq!(session.joining().dir().to_str(), Some("c"), "dir");
        assert_eq!(session.joining().peers().len(), 1, "peer");
        let default = NamespaceName::default_name();
        let ops = [
            Op::Get(b"a".to_vec()),
            Op::Put(b"b".to_vec(), b"1".to_vec()),
            Op::Delete(b"c".to_vec()),
        ];
        assert!(
            session.ops().eq(ops.iter().map(|op| (&default, op))),
            "ops in order"
        );
        assert_eq!(
            session.joining().namespace(),
            &default,
            "the default namespace"
        );
        let named =
            format!("client --dir c --peer 2=127.0.0.1:7002,{peer_key} --namespace payments get a");
        let Ok(Invocation::Client(named)) = parse(args(&named)) else {
            panic!("parses");
        };
        assert_eq!(
            named.joining().namespace().as_str(),
            "payments",
            "a namespace"
        );
        let within = format!(
            "client --dir c --peer 2=127.0.0.1:7002,{peer_key} --namespace payments get a in ledger put b 1"
        );
        let Ok(Invocation::Client(within)) = parse(args(&within)) else {
            panic!("parses");
        };
        let routed: Vec<_> = within
            .ops()
            .map(|(namespace, op)| (namespace.as_str(), op))
            .collect();
        let get = Op::Get(b"a".to_vec());
        let put = Op::Put(b"b".to_vec(), b"1".to_vec());
        assert_eq!(
            routed,
            [("ledger", &get), ("payments", &put)],
            "its own, then the session's"
        );
        let peer = format!("--peer 2=127.0.0.1:7002,{peer_key}");
        for (bad, error) in [
            (format!("client --dir c {peer}"), UsageError::Nothing),
            (
                "client --dir c get a".to_owned(),
                UsageError::Missing("--peer"),
            ),
            (format!("client {peer} get a"), UsageError::Missing("--dir")),
            (
                format!("client --dir c {peer} put a"),
                UsageError::Missing("put"),
            ),
            (
                format!("client --dir c {peer} get"),
                UsageError::Missing("get"),
            ),
            (
                format!("client --dir c {peer} del"),
                UsageError::Missing("del"),
            ),
            (
                format!("client --dir c {peer} scan"),
                UsageError::Option("scan".to_owned()),
            ),
            (
                format!("client --dir c {peer} --namespace Payments get a"),
                UsageError::Value {
                    option: "--namespace",
                    value: "Payments".to_owned(),
                },
            ),
            (
                format!("client --dir c {peer} get a in"),
                UsageError::Missing("in"),
            ),
            (
                "client --dir c get a --charter".to_owned(),
                UsageError::Missing("--charter"),
            ),
            (
                format!("client --dir c {peer} get a in Ledger"),
                UsageError::Value {
                    option: "in",
                    value: "Ledger".to_owned(),
                },
            ),
        ] {
            assert_eq!(parse(args(&bad)), Err(error), "{bad:?}");
        }
    }

    #[test]
    fn an_mcp_line_parses() {
        let Ok(Invocation::Mcp(joining)) =
            parse(args("mcp --dir c --charter r --namespace memory"))
        else {
            panic!("parses");
        };
        assert_eq!(joining.namespace().as_str(), "memory", "namespace");
        assert_eq!(
            parse(args("mcp --dir c --charter r --listen x")),
            Err(UsageError::Option("--listen".to_owned())),
            "nothing but how to join"
        );
        assert_eq!(
            parse(args("mcp --charter r")),
            Err(UsageError::Missing("--dir"))
        );
    }

    #[test]
    fn a_line_changes_the_apps_of_a_namespace() {
        let line = "apps --dir c --charter r --namespace ledger install shop shop.wasm";
        let Ok(Invocation::Apps(installing)) = parse(args(line)) else {
            panic!("parses");
        };
        let (joining, installation) = installing.into_parts();
        assert_eq!(joining.namespace().as_str(), "ledger", "namespace");
        assert_eq!(
            installation,
            Installation::App("shop".parse().unwrap(), "shop.wasm".into())
        );
        for (bad, error) in [
            (
                "apps --dir c --charter r",
                UsageError::Missing("apps <change>"),
            ),
            ("apps --dir c uninstall shop", UsageError::Missing("--peer")),
            (
                "apps --dir c --charter r install shop",
                UsageError::Option("install shop".to_owned()),
            ),
        ] {
            assert_eq!(parse(args(bad)), Err(error), "{bad}");
        }
    }

    #[test]
    fn a_worker_line_parses() {
        let line = "worker bot --dir c --charter r --namespace bots --discord-token t";
        let run = format!("{line} --discord ws://g,http://a -- node --dir bot.js");
        let Ok(Invocation::Worker(working)) = parse(args(&run)) else {
            panic!("parses");
        };
        assert_eq!(working.worker().to_string(), "bot", "worker");
        assert_eq!(working.joining().namespace().as_str(), "bots", "namespace");
        assert_eq!(working.token(), Path::new("t"), "token");
        let discord = working.discord().unwrap();
        let urls = (discord.gateway(), discord.api());
        assert_eq!(urls, ("ws://g", "http://a"), "another Discord");
        let rest = args("--dir bot.js");
        assert_eq!(working.program(), ("node", rest.as_slice()), "its own");
        let Ok(Invocation::Worker(plain)) = parse(args(&format!("{line} -- node"))) else {
            panic!("parses");
        };
        assert_eq!(plain.discord(), None, "the real Discord");
        for (bad, error) in [
            ("worker".to_owned(), UsageError::Missing("worker")),
            (
                "worker a}b".to_owned(),
                UsageError::Value {
                    option: "worker",
                    value: "a}b".to_owned(),
                },
            ),
            (line.to_owned(), UsageError::Missing("--")),
            (
                format!("{line} node"),
                UsageError::Option("node".to_owned()),
            ),
            (
                "worker bot --dir c --charter r -- node".to_owned(),
                UsageError::Missing("--discord-token"),
            ),
            (
                format!("{line} --discord ws://g -- node"),
                UsageError::Value {
                    option: "--discord",
                    value: "ws://g".to_owned(),
                },
            ),
        ] {
            assert_eq!(parse(args(&bad)), Err(error), "{bad:?}");
        }
    }

    #[test]
    fn a_redis_line_parses() {
        let peer_key = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
        let line = format!(
            "redis --dir c --peer 2=127.0.0.1:7002,{peer_key} --namespace cache --listen 127.0.0.1:6380"
        );
        let Ok(Invocation::Redis(gateway)) = parse(args(&line)) else {
            panic!("parses");
        };
        assert_eq!(gateway.joining().namespace().as_str(), "cache", "namespace");
        assert_eq!(gateway.joining().peers().len(), 1, "peer");
        assert_eq!(
            gateway.listen(),
            "127.0.0.1:6380".parse().unwrap(),
            "listen"
        );
        let Ok(Invocation::Redis(plain)) = parse(args("redis --dir c --charter r")) else {
            panic!("parses");
        };
        assert_eq!(plain.listen(), Gateway::DEFAULT_LISTEN, "the default port");
        assert_eq!(
            plain.joining().namespace(),
            &NamespaceName::default_name(),
            "the default namespace"
        );
        for (bad, error) in [
            ("redis --dir c", UsageError::Missing("--peer")),
            ("redis --charter r", UsageError::Missing("--dir")),
            (
                "redis --dir c --charter r --listen",
                UsageError::Missing("--listen"),
            ),
            (
                "redis --dir c --charter r --listen x",
                UsageError::Value {
                    option: "--listen",
                    value: "x".to_owned(),
                },
            ),
            (
                "redis --dir c --charter r get",
                UsageError::Option("get".to_owned()),
            ),
        ] {
            assert_eq!(parse(args(bad)), Err(error), "{bad:?}");
        }
    }

    #[test]
    fn an_archive_is_looked_at_alone() {
        assert_eq!(
            parse(args("archive a")),
            Ok(Invocation::Archive("a".into()))
        );
        for (bad, error) in [
            ("archive", UsageError::Missing("archive")),
            ("archive a b", UsageError::Option("b".to_owned())),
            (
                "run --id 4 --dir d --listen [::1]:1 --at 1970-01-01T00:00Z",
                UsageError::Without("--at", "--restore"),
            ),
        ] {
            assert_eq!(parse(args(bad)), Err(error), "{bad}");
        }
    }

    #[test]
    fn bad_lines_say_what_is_wrong() {
        for (line, error) in [
            ("", UsageError::Command),
            ("serve", UsageError::Command),
            ("key", UsageError::Missing("key")),
            ("key a b", UsageError::Option("b".to_owned())),
            (
                "run --dir d --listen 127.0.0.1:1",
                UsageError::Missing("--id"),
            ),
            (
                "run --id 1 --listen 127.0.0.1:1",
                UsageError::Missing("--dir"),
            ),
            ("run --id 1 --dir d", UsageError::Missing("--listen")),
            ("run --restore", UsageError::Missing("--restore")),
            ("run --id", UsageError::Missing("--id")),
            (
                "run --id 1 --verbose",
                UsageError::Option("--verbose".to_owned()),
            ),
            (
                "run --id one",
                UsageError::Value {
                    option: "--id",
                    value: "one".to_owned(),
                },
            ),
            (
                "run --peer 2=127.0.0.1:1",
                UsageError::Value {
                    option: "--peer",
                    value: "2=127.0.0.1:1".to_owned(),
                },
            ),
            (
                "run --split-busier 5000",
                UsageError::Value {
                    option: "--split-busier",
                    value: "5000".to_owned(),
                },
            ),
            (
                "run --split-busier 0,1",
                UsageError::Value {
                    option: "--split-busier",
                    value: "0,1".to_owned(),
                },
            ),
            (
                "run --split-above 0",
                UsageError::Value {
                    option: "--split-above",
                    value: "0".to_owned(),
                },
            ),
            (
                "run --client ed25519:00",
                UsageError::Value {
                    option: "--client",
                    value: "ed25519:00".to_owned(),
                },
            ),
        ] {
            assert_eq!(parse(args(line)), Err(error), "{line:?}");
        }
        assert_eq!(
            parse(args("key n1")),
            Ok(Invocation::Key("n1".into(), KeyPurpose::Transport)),
            "key"
        );
        assert_eq!(
            parse(args("key n1 --consensus")),
            Ok(Invocation::Key("n1".into(), KeyPurpose::Consensus)),
            "consensus key"
        );
        assert_eq!(
            parse(args("key n1 --caller")),
            Ok(Invocation::Caller("n1".into())),
            "caller"
        );
        assert_eq!(
            parse(args("key n1 --caller-key")),
            Ok(Invocation::Key("n1".into(), KeyPurpose::Caller)),
            "the caller's key, an operator's"
        );
        assert_eq!(
            parse(args("key n1 --wal")),
            Err(UsageError::Option("--wal".to_owned())),
            "no other key"
        );
        assert_eq!(
            parse(args("key n1 --consensus more")),
            Err(UsageError::Option("more".to_owned())),
            "nothing after"
        );
    }

    #[test]
    fn a_shard_splits_above_the_ceiling_of_where_it_keeps_its_keys() {
        let mut state = ShardState::default();
        let batch = WriteBatch::new()
            .put("a", "1")
            .put("b", "2")
            .put("c", "3")
            .put("d", "4");
        let _put = state.apply(Version::new(1), Command::Kv(batch)).sure();
        let four = Reading::from(&state);
        let footprint = four.footprint().sure().bytes();
        let low = Ceilings::new(ceiling(footprint - 1), ceiling(footprint));
        assert_eq!(
            low.split_point(four).sure(),
            Some(b"c".to_vec()),
            "in memory"
        );
        let high = Ceilings::new(ceiling(footprint), ceiling(footprint - 1));
        assert_eq!(
            high.split_point(four).sure(),
            None,
            "not by the pages' ceiling"
        );
        assert_eq!(
            high.of(Keeping::InPages),
            ceiling(footprint - 1),
            "in pages"
        );
        assert_eq!(Ceilings::default(), Ceilings::DEFAULT, "default");
        assert_eq!(
            Ceilings::DEFAULT.of(Keeping::InPages),
            Ceiling::PAGED,
            "8 GiB"
        );
        assert_eq!(
            Ceilings::DEFAULT.of(Keeping::InMemory),
            Ceiling::DEFAULT,
            "128 MiB"
        );
        assert_eq!(Ceiling::PAGED.bytes().get(), 8 << 30, "8 GiB it is");
    }
}
