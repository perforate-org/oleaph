//! An Oleaph DB node as a process: [`run`] opens the node's store in a
//! directory, serves it over QUIC, and takes commands from a console.
//!
//! ```text
//! <dir>/node.secret              the node secret every key is derived from
//! <dir>/shards/<id>/log/         the signed Raft log of each shard's replica
//! <dir>/shards/<id>/snapshot/    its latest snapshot
//! <dir>/seeds/<id>/              a shard a split or a restore made, until it is planted
//! <dir>/bft/<id>/                the journal of each BFT shard's replica
//! ```

pub mod args;
pub mod charter;
pub mod chores;
pub mod client;
pub mod complaints;
pub mod console;
pub mod shown;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::fmt;
use std::fs;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_allowance::Allowance;
use oleaph_bft::{Directory as _, Listed};
use oleaph_crypto::{DualKey, KeyPurpose, NodeSecret, Principal, ResistantKey, VerifyingKey};
use oleaph_http::{Door, Views};
use oleaph_levels::Release;
use oleaph_logs::{Journal, Level};
use oleaph_meta::global::Listings;
use oleaph_meta::{Announcement, Chartered, Gateway, JudgeNode, Known, MetaError, Model};
use oleaph_net::{
    Endpoint, NetError, Offer, Quic, Replicas, Server, Store, Taken, Telling, Tidings,
};

use crate::client::Publishing;
use crate::client::{Engine, Indexed};
use oleaph_objects::Depot;
use oleaph_program::Program;
use oleaph_raft::{Backup, Member, NodeId, Peer};
use oleaph_shard::ShardId;
use oleaph_statements::Statements;
use oleaph_storage::{Deadline, Window};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines, Stdin};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::args::seating::Seating;
use crate::args::{Http, Numbered, Served, Settings, Start};
use crate::charter::bodies;
use crate::charter::founding::{self, Unfounded};
use crate::charter::lineage::{self, Born, Cradles, Lineage, Nursery, Told};
use crate::charter::restore;
use crate::charter::votes::{Credentials, Votes};
use crate::charter::{Committees, Hosting, Seat};
use crate::chores::balance::fare::Witness;
use crate::chores::balance::space::{self, Uncreated};
use crate::chores::balance::split;
use crate::chores::committees::{self, errand, follow};
use crate::chores::install::makers::Makers;
use crate::chores::install::{Unrecorded, finding, shadow, widening};
use crate::chores::{
    Chore, Rounds, Turns, archive, balance, index, install, levels, outcall, reap, report, sweep,
};
use crate::complaints::complain;
use crate::console::{Reply, execute};
use crate::shown::Graphs;
use crate::shown::noticing;
use crate::shown::others::Others;
use crate::shown::overview::{Desk, Doors, Protocol, View};
use oleaph_charter::{Charter, Keeps};
use oleaph_join::secret::SecretFile;
use oleaph_join::{Anchors, ClusterUrl, HostPort};
use oleaph_release as release;
use oleaph_vault::Directory;
use oleaph_words::Words;

/// The folder of a node's own where its BFT replicas keep theirs.
const REPLICAS: &str = "bft";
/// Where in its directory a node saves its search indexes.
const INDEXES: &str = "index";
/// Where in its directory a node saves its indexes of the words of texts.
const WORDS: &str = "words";
/// Where in its directory a node keeps the pages its apps drew.
const PAGES: &str = "pages";
/// Where it keeps the certificates that it has made.
const CERTIFICATES: &str = "certificates";

/// Why a node stopped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NodeError {
    /// The console or the directory failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The endpoint could not start.
    #[error(transparent)]
    Net(#[from] NetError),
    /// A replica failed.
    #[error(transparent)]
    Raft(#[from] oleaph_raft::Error),
    /// What a space changes could not be followed.
    #[error(transparent)]
    Trail(#[from] oleaph_trail::Error),
    /// A space keeps not what it changes.
    #[error("{0} does not keep what it changes: `changes {0} kept` in the console has it do so")]
    Unfollowable(oleaph_meta::SpaceName),
    /// What a space changed by a moment is kept no more.
    #[error("what changed by {0} is kept no more: start without --from, with a new copy")]
    Forgotten(args::archival::moment::Moment),
    /// It did not join its cluster as a client, or a charter is wrong.
    #[error(transparent)]
    Join(#[from] oleaph_join::Error),
    /// A space that shares its shard with others is not opened, or not
    /// erased.
    #[error(transparent)]
    Unopened(#[from] oleaph_client::Unopened),
    /// A CI job did not put its version of an app in place.
    #[error(transparent)]
    Unsent(#[from] oleaph_publish::Unsent),
    /// The project's settings do not say how to deploy an app.
    #[error(transparent)]
    Unsettled(#[from] args::project::Unsettled),
    /// No repository was linked to an app.
    #[error(transparent)]
    Unlinked(#[from] client::installing::linking::Unlinked),
    /// The jobs of a repository cannot be told how to deploy an app.
    #[error(transparent)]
    Pipeless(#[from] oleaph_link::Unlinked),
    /// The checkout does not tell what a machine built.
    #[error(transparent)]
    Untraced(#[from] client::installing::checkout::Untraced),
    /// A branch that is followed was not put in place.
    #[error(transparent)]
    Astray(#[from] client::installing::following::Astray),
    /// What a Radicle node's CI broker told of was not put in place.
    #[error(transparent)]
    Unfollowed(#[from] client::installing::radicle::Unfollowed),
    /// An app was built with a Go that is not to replace that of the live version.
    #[error(transparent)]
    Dated(#[from] client::installing::dated::Dated),
    /// A CI job has nothing to show whose it is.
    #[error(
        "the job has no token: GitHub Actions needs `permissions: id-token: write`, and other \
         services give one in OLEAPH_TOKEN. A machine with a key of its own names it with --key"
    )]
    Passless,
    /// The meta shard was not reached, or failed.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// The meta shard did not record what a space was to install.
    #[error(transparent)]
    Unrecorded(#[from] Unrecorded),
    /// A charter of a shard this node keeps could not be read, or is
    /// wrong.
    #[error(transparent)]
    Charter(#[from] oleaph_charter::Error),
    /// A BFT shard cannot start from the state its charter names.
    #[error(transparent)]
    Unfounded(#[from] Unfounded),
    /// A node that waits to be added names no peer to trust, holds no
    /// shard yet and keeps no BFT shard: no leader could ever add it.
    #[error("a node that joins needs --peer, --found or --restore")]
    Unpeered,
    /// A program's state would be in a space whose nodes do not trust
    /// one another, while one of them alone runs it.
    #[error("{0} is a byzantine fault tolerant space: a daemon needs a CFT one")]
    Untrusting(oleaph_meta::SpaceName),
    /// A daemon was to call apps of another space or to serve them, though its
    /// nodes would not check who it is.
    #[error(
        "{0} is a crash fault tolerant space: a daemon calls and serves the apps of its own one and of BFT ones"
    )]
    Unguarded(oleaph_meta::SpaceName),
    /// The daemon cannot go on without its operator.
    #[cfg(unix)]
    #[error("the daemon stopped: {0}")]
    Daemon(#[from] lenticel_runner::Stopped),
    /// This system cannot end a program with all it started.
    #[cfg(not(unix))]
    #[error("a daemon runs on Linux and macOS only")]
    Unresident,
    /// The cluster could not be founded from what another left.
    #[error(transparent)]
    Unrestored(#[from] restore::Unrestored),
    /// A BFT shard could not be taken back to a moment.
    #[error(transparent)]
    Unwound(#[from] charter::rewind::Unwound),
    /// The node's directory is another release's.
    #[error("{0}: start on another directory, or with that release")]
    Release(#[from] release::Foreign),
    /// The archive could not be read.
    #[error(transparent)]
    Archive(#[from] oleaph_raft::Broken),
    /// A cluster founded from what another left would send to an archive
    /// that holds something already.
    #[error("--archive names an archive in use: a restored cluster needs a new one")]
    Archived,
    /// The folder of an app to put in place is not one that a build left.
    #[error(transparent)]
    Unbuilt(#[from] oleaph_deploy::Unbuilt),
    /// The bucket that is to keep an app's files did not.
    #[error(transparent)]
    Undeployed(#[from] oleaph_deploy::Unrecorded),
    /// The buckets of a space, or their copies, could not be read or
    /// written.
    #[error(transparent)]
    Kept(#[from] oleaph_keeper::Trouble),
    /// Some buckets, or an archive, are not copied to all places they are to
    /// be copied to: how each of them fared.
    #[error("not all is copied\n{0}")]
    Uncopied(String),
    /// Some logs are not sent to all places they are to be sent to: how it went
    /// at each.
    #[error("not all is sent\n{0}")]
    Unforwarded(String),
    /// An archive did not come back whole from its copies: what of it did.
    #[error("not all came back: it restores nothing for sure\n{0}")]
    Unbrought(String),
    /// Some files of the copies at a place are not as they were put, or could
    /// not be read: what each place has.
    #[error("not all is whole\n{0}")]
    Damaged(String),
    /// Some copies were not pruned: why.
    #[error("not all is pruned\n{0}")]
    Unpruned(String),
    /// A client's operation failed.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// A BFT replica's journal failed.
    #[error(transparent)]
    Journal(#[from] oleaph_wal::Error),
    /// A split made a shard whose committee the registry did not list.
    #[error("the registry lists no committee of {0}, which a split made")]
    Unlisted(ShardId),
    /// A shard came of one this node runs no replica of.
    #[error("{0} came of {1}, which this node runs no replica of")]
    Orphan(ShardId, ShardId),
    /// The engine that runs Wasm procedures could not be made.
    #[cfg(feature = "wasm")]
    #[error(transparent)]
    Wasm(#[from] oleaph_wasm::Unmade),
    /// The file of an app's body could not be read.
    #[error(transparent)]
    Untold(#[from] args::installation::Untold),
    /// An app's body is not one a space takes.
    #[error("no such app is taken: {0}")]
    Unadmitted(#[from] oleaph_storage::Unadmitted),
    /// The client that sends an app's outcalls could not be made.
    #[error(transparent)]
    Outcalls(#[from] oleaph_http::Unmade),
    /// The file of the models that apps ask is wrong.
    #[error("{}: {error}", path.display())]
    Models {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        error: oleaph_http::BadModels,
    },
    /// The model that embeds passages for search did not load.
    #[error("the embedder: {0}")]
    Embedder(#[from] oleaph_infer::LoadError),
    /// The reranker could not be loaded.
    #[error("the reranker: {0}")]
    Reranker(#[source] oleaph_infer::LoadError),
    /// The judge's model is not the one its digest names.
    #[error("the judge: {0}")]
    Judge(#[source] oleaph_infer::LoadError),
    /// The file of the access keys S3 requests are signed by is wrong.
    #[error("{}: {error}", path.display())]
    Keyring {
        /// The keyring's file.
        path: PathBuf,
        /// What is wrong with it.
        error: oleaph_objects::s3::Unreadable,
    },
}

/// The public key for `purpose` of the node whose secret is in `dir`,
/// creating the secret when there is none.
///
/// # Errors
///
/// When the secret cannot be read or written.
pub fn key(dir: &Path, purpose: KeyPurpose) -> io::Result<VerifyingKey> {
    let (secret, _) = SecretFile::of_node(dir).load_or_create()?;
    Ok(secret.public_key(purpose))
}

/// The key the node whose directory is `dir` is to vote with in `seating`,
/// drawn if it has none yet.
///
/// # Errors
///
/// When the keys cannot be read or written, or the node runs and has them
/// open.
pub fn vote(dir: &Path, seating: Seating) -> io::Result<ResistantKey> {
    Votes::new(dir).next(seating)
}

/// The pair of keys of the operator whose secret is in the file `path`,
/// creating the secret when there is none.
///
/// # Errors
///
/// When the secret cannot be read or written.
pub fn operator_key(path: &Path) -> io::Result<DualKey> {
    let (secret, _) = SecretFile::of_operator(path).load_or_create()?;
    Ok(secret.public())
}

/// The `signature` line of a registration that the operator whose secret
/// is in the file `path` signs `statement` with, as a node's console
/// prints it for the operator.
///
/// # Errors
///
/// When the secret cannot be read.
pub fn operator_sign(path: &Path, statement: &[u8]) -> io::Result<String> {
    let secret = SecretFile::of_operator(path).load()?;
    Ok(format!("signature {}", secret.sign(statement)))
}

/// The secret in `dir` as the text that a client goes by, creating it if there
/// is none.
///
/// # Errors
///
/// When the secret cannot be read or written.
pub fn secret(dir: &Path) -> io::Result<String> {
    Ok(SecretFile::of_node(dir).text()?.reveal())
}

/// The URL that clients connect to the node in `dir` at, which is at `at`,
/// creating its secret if there is none.
///
/// # Errors
///
/// When the secret cannot be read or written.
pub fn url(dir: &Path, at: HostPort) -> io::Result<ClusterUrl> {
    Ok(ClusterUrl::of_node(
        principal(dir, KeyPurpose::Transport)?,
        at,
    ))
}

/// The URL that clients connect to the node `me` at: from this machine, if it
/// listens at every address.
fn url_of(me: &Peer) -> ClusterUrl {
    let addr = me.addr();
    let host = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip @ (IpAddr::V4(_) | IpAddr::V6(_)) => ip,
    };
    let at = SocketAddr::new(host, addr.port());
    ClusterUrl::of_node(Principal::of(me.key().key()), at.into())
}

/// The principal of the key for `purpose` of the node in `dir`, creating its
/// secret if there is none.
///
/// # Errors
///
/// When the secret cannot be read or written.
pub fn principal(dir: &Path, purpose: KeyPurpose) -> io::Result<Principal> {
    key(dir, purpose).map(|key| Principal::of(&key))
}

/// Tells the console the node is ready, and where it serves its
/// metrics, if it does; or where it searches, if that is all it is for.
async fn announce(
    out: &mut tokio::io::Stdout,
    scrapes: &shown::metrics::Endpoint,
    serving: &Serving,
    engine: Option<&TcpListener>,
    me: &Peer,
) -> io::Result<()> {
    if let Some(engine) = engine {
        let addr = engine.local_addr()?;
        return say(out, &format!("searching at http://{addr}")).await;
    }
    let ready = format!(
        "ready at {} (type a command, or anything else for help)",
        url_of(me)
    );
    say(out, &ready).await?;
    if let Some(addr) = serving.redis() {
        out.write_all(format!("serving default to Redis clients at {addr}\n").as_bytes())
            .await?;
    }
    if let Some(web) = &serving.http {
        out.write_all(format!("calling apps over HTTP at {}\n", web.origin()).as_bytes())
            .await?;
    }
    if let Some(sql) = &serving.postgres {
        out.write_all(format!("answering SQL at postgres://{}/default\n", sql.addr()).as_bytes())
            .await?;
    }
    if let Some(buckets) = &serving.s3 {
        out.write_all(format!("answering S3 requests at http://{}\n", buckets.addr()).as_bytes())
            .await?;
    }
    if let Some(desk) = &serving.desk {
        out.write_all(format!("the console at http://{}\n", desk.addr()).as_bytes())
            .await?;
    }
    if let Some(addr) = scrapes.local_addr()? {
        out.write_all(format!("metrics at http://{addr}/metrics\n").as_bytes())
            .await?;
    }
    Ok(())
}

/// Runs Lua scripts in this process's states from now on, when the node
/// is built with them; a process that runs them already goes on so.
#[cfg(feature = "lua")]
pub(crate) fn speak_lua() {
    let lua = Arc::new(oleaph_lua::Lua51::default());
    let _already = oleaph_storage::interpret_with(oleaph_storage::Language::Lua, lua);
}

/// Leaves this process's states without Lua: the node is built without it.
#[cfg(not(feature = "lua"))]
pub(crate) const fn speak_lua() {}

/// Runs Wasm procedures in this process's states from now on, when the
/// node is built with them, within the default limits, keeping what it
/// compiles under `dir`; a process that runs them already goes on so.
///
/// # Errors
///
/// When the engine cannot be made.
#[cfg(feature = "wasm")]
pub(crate) fn speak_wasm(dir: &Path) -> Result<(), NodeError> {
    let wasm = oleaph_wasm::Wasm::new(oleaph_wasm::Limits::default())?;
    wasm.keep_compiled_in(dir.join("compiled"));
    let wasm = Arc::new(wasm);
    let _already = oleaph_storage::interpret_with(oleaph_storage::Language::Wasm, wasm);
    Ok(())
}

/// Leaves this process's states without Wasm: the node is built without
/// it.
#[cfg(not(feature = "wasm"))]
pub(crate) const fn speak_wasm(_dir: &Path) -> Result<(), NodeError> {
    Ok(())
}

/// Runs what this node is built to run in this process's states, keeping
/// what it compiles under `dir`.
pub(crate) fn speak(dir: &Path) -> Result<(), NodeError> {
    speak_lua();
    speak_wasm(dir)
}

/// Whether `body` may be sent to a shard to install as an app, as far as a
/// client that compiles nothing can tell.
///
/// # Errors
///
/// When it is no component, or larger than a space lets an app be.
#[cfg(feature = "wasm")]
pub(crate) fn weigh_app(body: &[u8]) -> Result<(), NodeError> {
    Ok(oleaph_wasm::weigh(body, &oleaph_storage::Sizes::DEFAULT)?)
}

/// Lets every body through: the node is built without Wasm, and the
/// shard's members, which have it, refuse what is no app.
#[cfg(not(feature = "wasm"))]
pub(crate) const fn weigh_app(_body: &[u8]) -> Result<(), NodeError> {
    Ok(())
}

/// How long a replica that lacks the body of an app waits before it looks
/// in the meta shard's records again.
const MODULE_WAIT: Duration = Duration::from_millis(20);

/// Fetches the bodies of the apps this process lacks from its replica of
/// the meta shard, which keeps every body once recorded.
#[derive(Debug)]
struct FromMeta(oleaph_net::Inbox);

impl oleaph_storage::Modules for FromMeta {
    /// Waits until the meta shard's replica here has the body: a replica
    /// runs no call of an app before it has its body, as every other
    /// replica of its shard does.
    fn fetch(&self, digest: oleaph_storage::Digest) -> Option<Arc<[u8]>> {
        loop {
            if let Some(body) = self.find(digest) {
                return Some(body);
            }
            std::thread::sleep(MODULE_WAIT);
        }
    }

    fn find(&self, digest: oleaph_storage::Digest) -> Option<Arc<[u8]>> {
        let meta = self.0.replica(ShardId::META)?;
        let recorded = meta.read_local(|state| oleaph_meta::module(state.kv(), digest));
        let body = recorded
            .ok()
            .flatten()
            .and_then(oleaph_meta::Module::body)?;
        Some(body.into())
    }
}

/// Keeps each replica `store` holds as its space's records say: how
/// it syncs and protects its log, the apps its shard installs, and its level. What is
/// left as it was is kept on the next round.
async fn keep_spaces(store: &Store, ask: &Quic) {
    drop(space::keep(store));
    // What the meta shard did not record is told it again on the next round.
    drop(levels::follow(store, ask).await);
    let _applied = install::install(&store.inbox(), ask).await;
}

/// What embeds passages and queries for search, and what routes
/// questions: the embedding model `settings` name judges which card
/// answers when there is one, glev's routing hybrid otherwise.
fn encoder_and_router(
    settings: &Settings,
) -> Result<(oleaph_index::Encoder, oleaph_route::Router), NodeError> {
    Ok(match settings.embedder() {
        Some(file) => {
            let model = Arc::new(oleaph_infer::Embedder::open(file)?);
            (
                oleaph_index::Encoder::Embedded(Arc::clone(&model)),
                oleaph_route::Router::embedded(model),
            )
        }
        None => (oleaph_index::Encoder::Lexical, oleaph_route::Router::new()),
    })
}

/// What reads the best of what a reranked search finds, if `settings`
/// name a model for it.
fn reader(settings: &Settings) -> Result<Option<oleaph_index::Reader>, NodeError> {
    settings
        .reranker()
        .map(|file| {
            let model = oleaph_infer::Reranker::open(file).map_err(NodeError::Reranker)?;
            Ok(oleaph_index::Reader::new(model))
        })
        .transpose()
}

/// The judge `settings` has the node run, if any, started once its model
/// is verified, which reads the whole file.
async fn judge(settings: &Settings) -> Result<Option<Arc<oleaph_judge::Judge>>, NodeError> {
    let Some(launch) = settings.judge().cloned() else {
        return Ok(None);
    };
    let judge = tokio::task::spawn_blocking(move || oleaph_judge::Judge::serve(launch))
        .await
        .map_err(|error| NodeError::Judge(oleaph_infer::LoadError::Malformed(error.to_string())))?
        .map_err(NodeError::Judge)?;
    Ok(Some(Arc::new(judge)))
}

/// Runs the node `settings` describe until the console says `quit` or
/// closes.
///
/// # Errors
///
/// When the node cannot start, or the console fails.
#[expect(
    clippy::too_many_lines,
    reason = "the node's one loop: an arm per chore, which reads best in one place"
)]
pub async fn run(settings: Settings) -> Result<(), NodeError> {
    // A node that serves no clients itself opens many files all the same.
    let _files = oleaph_doors::widen();
    if let Some(most) = settings.unanswered() {
        oleaph_doors::allow_unanswered(most);
    }
    settings.proxies().clone().stand_here();
    if let Some(most) = settings.connections_each() {
        oleaph_doors::allow_each(most);
    }
    claim(settings.dir())?;
    let (secret, _) = SecretFile::of_node(settings.dir()).load_or_create()?;
    let credentials = Credentials::new(settings.id(), &secret, settings.dir());
    let Opened {
        store,
        quic,
        server,
        replicas,
        mut lineage,
        mut born,
        mut unrecorded,
        anchors,
        chunks,
        views,
        me,
        said: restored,
        journal,
        allowance,
    } = open(&settings, secret, &credentials).await?;
    let mut out = tokio::io::stdout();
    let scrapes = shown::metrics::Endpoint::bind(settings.metrics()).await?;
    let engine = match settings.searches() {
        Some(engine) => {
            let listener = TcpListener::bind(engine.listen()).await?;
            Some((listener, (engine.access()?, engine.sources()?)))
        }
        None => None,
    };
    let mut commands = match engine {
        Some(_) => Commands::none()?,
        None => Commands::console(),
    };
    let searching = engine.as_ref().map(|(listener, _)| listener);
    announce(&mut out, &scrapes, &server, searching, &me).await?;
    journal.note(Level::Info, &starting_as(settings.listen(), env::args()));
    for line in restored {
        say(&mut out, &line).await?;
    }
    let mut beats = Rounds::new(Chore::Beat, report::EVERY);
    let mut told = report::Beats::new(announcements(&settings, &server));
    let mut sweeps = Rounds::new(Chore::Sweep, sweep::EVERY);
    let mut checks = Rounds::new(Chore::Check, split::EVERY);
    let mut records = Rounds::new(Chore::Record, report::EVERY);
    let mut follows = Rounds::new(Chore::Follow, follow::EVERY);
    let mut keeps = Rounds::new(Chore::Keep, chores::KEPT_EVERY);
    let mut replaces = Rounds::new(Chore::Endorse, committees::endorse::EVERY);
    let mut errands = Rounds::new(Chore::Errand, errand::EVERY);
    let starts = Starts::new(&anchors, &credentials);
    let mover = within(&settings, me.clone(), (&store, &server), starts)?;
    let mover = mover.signing(oleaph_client::Signer::key(credentials.caller().clone()));
    let mut movers = errand::Movers::new(mover);
    let mut looks = rounds(errand::MOVES_EVERY);
    let mut reaps = Rounds::new(Chore::Reap, reap::EVERY);
    let sending = outcall::Sending::new(
        outcall::sender(settings.models())?,
        // A message or an answer may be handled across shards.
        within(&settings, me.clone(), (&store, &server), starts)?,
    );
    let mut sends = outcall::rounds::Rounds::start(sending, store.inbox(), replicas.clone());
    let vouching = settings.http().and_then(|http| http.services());
    let sights = committees::look::Looks::start(services(vouching)?, replicas.clone());
    let mut archives = Rounds::new(Chore::Archive, archive::LOOKS);
    let mut archiving = settings
        .archive()
        .map(|kept| {
            let archive = kept.place().open()?;
            let births = lineage.cradles().clone();
            let client = within(&settings, me.clone(), (&store, &server), starts)?;
            let bodies = archive::bodies::Bodies::new(chunks.depot(), Arc::new(client));
            let archiving = archive::Archiving::new(archive, kept.kept(), births).with(bodies);
            // One that was built to look for its flaws is many times as long.
            let program = if cfg!(debug_assertions) {
                None
            } else {
                Some(Program::own()?)
            };
            Ok::<_, NodeError>(archiving.running(program))
        })
        .transpose()?;
    let _returns = settings
        .archive()
        .map(|kept| {
            let client = within(&settings, me.clone(), (&store, &server), starts)?;
            let client = client.signing(oleaph_client::Signer::key(credentials.caller().clone()));
            let from = (settings.charters(), settings.dir().as_path());
            Ok::<_, NodeError>(archive::returns::Returns::start(
                client,
                kept.place().open()?,
                from,
            )?)
        })
        .transpose()?;
    let mut reaping = reap::Reaping::default();
    let mut balancing = balance::Balancing::default();
    let mut discarding = install::discard::Discarding::default();
    let mut seating = balance::seat::Seating::default();
    let witness = Witness::new(
        (settings.id(), settings.dir(), settings.upkeep().reserve()),
        store.inbox(),
        replicas.clone(),
    );
    let mut placing = space::Placing::within(allowance, settings.dir())?;
    let mut places = rounds(space::Placing::EVERY);
    let mut flushes = space::Flushes::default();
    let (encoder, router) = encoder_and_router(&settings)?;
    let words = Words::new(settings.dir().join(WORDS), encoder.clone());
    server.score_with(words.clone());
    let indexes = index::Indexes::new(encoder, settings.dir().join(INDEXES), words);
    let indexes = match reader(&settings)? {
        Some(reader) => indexes.read_by(reader),
        None => indexes,
    };
    server.search_with(&indexes);
    server.judge_with(judge(&settings).await?);
    server.route_with(router);
    let mut indexings = Rounds::new(Chore::Index, index::EVERY);
    let mut indexing: Option<tokio::task::JoinHandle<usize>> = None;
    let mut tidying = index::Tidying::new(indexes.clone());
    let _shadows = shadow::Shadows::start(store.inbox(), replicas.clone(), indexes.clone());
    let _findings = finding::Findings::start(
        within(&settings, me.clone(), (&store, &server), starts)?,
        replicas.clone(),
    );
    let _clearing = reap::Clearing::start(
        within(&settings, me.clone(), (&store, &server), starts)?,
        store.inbox(),
    );
    let engine = engine
        .map(|(listener, serving)| {
            let client = within(&settings, me.clone(), (&store, &server), starts)?;
            let shelf = Indexed::new(
                client,
                (store.inbox(), quic.clone()),
                credentials.caller().clone(),
                indexes.clone(),
            );
            Ok::<_, NodeError>(Engine::start(listener, shelf, serving)?)
        })
        .transpose()?;
    let turns = Turns::default();
    // Charters of no shared shard bring nothing, and none is founded beside.
    if lineage.shared().is_empty() {
        turns.over(Chore::Errand);
    }
    if unrecorded.is_empty() {
        turns.over(Chore::Record);
    }
    if archiving.is_none() {
        turns.over(Chore::Archive);
    }
    let mut homes = balance::homes::Round::default();
    let mut attends = rounds(ATTENDED);
    let chores = async {
        loop {
            // A shard founded since the last round is among them.
            let shared = lineage.shared();
            tokio::select! {
                () = beats.next(&turns) => {
                    turns.begin(Chore::Beat);
                    // A beat that failed is made again on the next one.
                    drop(report::heartbeat(&store, &quic, &mut told).await);
                    let _went = widening::go_on(&store.inbox()).await;
                    turns.end(Chore::Beat);
                }
                () = keeps.next(&turns) => {
                    turns.begin(Chore::Keep);
                    keep_spaces(&store, &quic).await;
                    flushes.next(&store, &quic, &anchors).await;
                    turns.end(Chore::Keep);
                }
                _ = places.tick() => placing.next(&store, replicas.all()),
                () = sends.ended() => {
                    // The one that ends first may have begun before it was
                    // asked for, the next began after it.
                    turns.end(Chore::Send);
                    turns.begin(Chore::Send);
                }
                () = reaps.next(&turns) => {
                    turns.begin(Chore::Reap);
                    // A value left unreaped is found again on the next pass.
                    reaping.attend(&replicas.all());
                    let _proposed = reaping.next(&store).await;
                    turns.end(Chore::Reap);
                }
                () = archives.next(&turns), if archiving.is_some() => {
                    let looked = match &mut archiving {
                        Some(archiving) => {
                            if turns.is_wanted(Chore::Archive) {
                                archiving.hurry();
                            }
                            archiving.next(&store, &replicas.all()).await
                        }
                        None => archive::Looked::Busy,
                    };
                    if let archive::Looked::Began(said) = looked {
                        for line in said {
                            say(&mut tokio::io::stdout(), &line).await?;
                        }
                        turns.end(Chore::Archive);
                        turns.begin(Chore::Archive);
                    }
                }
                () = sweeps.next(&turns) => {
                    turns.begin(Chore::Sweep);
                    // A sweep that did not finish is made again on the next one.
                    let _swept: Option<oleaph_client::Collected> = sweep::sweep(&store, &quic, &anchors).await;
                    turns.end(Chore::Sweep);
                }
                connection = scrapes.accept() => {
                    // A scraper that failed asks again on its next scrape.
                    if let Ok(stream) = connection {
                        let held = replicas.all();
                        let beside = shown::metrics::Beside::new((&chunks, archiving.as_ref()), (&held, &views), &homes);
                        drop(shown::metrics::answer(&store, beside, stream).await);
                    }
                }
                () = checks.next(&turns) => {
                    turns.begin(Chore::Check);
                    // A shard left too large is split on the next check.
                    drop(split::grow(&store, &quic, settings.ceilings()).await);
                    // A lead or shard left as it is moves on a later check.
                    let _stepped = balancing.next(&store, &quic, &settings).await;
                    // A replica not placed is on a later one, too.
                    balance::homes::inquire(&store);
                    homes =
                        balance::homes::next((&store, &quic), &witness, settings.upkeep().lost_after()).await;
                    let _seated = seating.next(&store, &quic, settings.id()).await;
                    let archive = archiving.as_ref().map(archive::Archiving::archive);
                    discarding.next(&store, archive).await;
                    if homes.pace() == balance::homes::Pace::Moving {
                        checks.hasten(balance::homes::SOON);
                    }
                    turns.end(Chore::Check);
                }
                _ = attends.tick() => {
                    // It reads whole states from the disk.
                    tokio::task::block_in_place(|| lineage.attend(&replicas));
                    note(lineage.told(), &journal).await?;
                }
                Some(birth) = born.recv() => {
                    tell((UNSTARTED, bear(&mut lineage, birth, &replicas))).await?;
                }
                () = follows.next(&turns) => {
                    turns.begin(Chore::Follow);
                    // A shard left behind its registry follows on the next round.
                    let missed = follow_all((&store, &quic, &anchors), &replicas, settings.id()).await;
                    // The shards splits handed on first: a replica that made
                    // the split starts from what it handed on.
                    while let Ok(birth) = born.try_recv() {
                        tell((UNSTARTED, bear(&mut lineage, birth, &replicas))).await?;
                    }
                    for adoption in &missed {
                        tell((UNSTARTED, lineage.adopt(adoption, &replicas))).await?;
                    }
                    turns.end(Chore::Follow);
                }
                () = replaces.next(&turns) => {
                    turns.begin(Chore::Endorse);
                    let kept = replicas.all();
                    let divided = divisible(kept.keys(), &shared);
                    committees::attend((&store, &quic, &anchors), &kept, &divided, &credentials).await;
                    let net = (&store, &quic, &anchors);
                    let founded = lineage.founded();
                    let room = settings.founding().saturating_sub(founded.len());
                    let known = (&shared, |shard| lineage.is_gone(shard));
                    committees::found::attend(net, &kept, known, room).await;
                    let removed = committees::remove::removed(net, &kept, &shared, &founded).await;
                    drop(kept);
                    for shard in removed {
                        let left = lineage.remove(shard, &replicas, SystemTime::now());
                        tell(("a shard was not removed", left)).await?;
                    }
                    tell(("a shard's files stay", lineage.clear())).await?;
                    turns.end(Chore::Endorse);
                }
                () = errands.next(&turns), if !shared.is_empty() => {
                    turns.begin(Chore::Errand);
                    carry_all((&store, &quic, &anchors), &replicas, &shared).await;
                    turns.end(Chore::Errand);
                }
                _ = looks.tick(), if !shared.is_empty() => {
                    let kept = replicas.all();
                    movers.look(&kept, shared.keys());
                    follow::follow_awaiting((&store, &quic, &anchors), &kept, shared.keys()).await;
                }
                () = indexings.next(&turns) => {
                    // One round at a time: embedding may take longer than a tick.
                    if indexing.as_ref().is_none_or(tokio::task::JoinHandle::is_finished) {
                        turns.end(Chore::Index);
                        let indexes = indexes.clone();
                        let held = store.replicas();
                        let committees = replicas.clone();
                        indexing = Some(tokio::task::spawn_blocking(move || {
                            indexes.keep_up(held, &committees)
                        }));
                        turns.begin(Chore::Index);
                    }
                    // Merging takes longer still, so the rounds go on beside it.
                    tidying.next();
                }
                () = records.next(&turns), if !unrecorded.is_empty() => {
                    turns.begin(Chore::Record);
                    unrecorded = Box::pin(record(&store, &quic, unrecorded)).await?;
                    turns.end(Chore::Record);
                    if unrecorded.is_empty() { turns.over(Chore::Record); }
                }
            }
        }
    };
    let console = async {
        while let Some(line) = commands.next().await? {
            let held = replicas.all();
            let (net, own) = ((&quic, &anchors), &credentials);
            match execute((&store, &witness, &indexes, &views), &held, net, own, &line).await {
                Reply::Show(text) => say(&mut out, &text).await?,
                Reply::After(chore) => {
                    let came = turns.after(chore).await;
                    say(&mut out, &format!("ok: {came}")).await?;
                }
                Reply::Quit => break,
            }
        }
        Ok(())
    };
    // Apart, so that a chore that waits for another node, or for a quorum
    // that is gone, keeps nobody from the console.
    let stopped: Result<(), NodeError> = tokio::select! {
        stopped = chores => stopped,
        stopped = console => stopped,
    };
    match &stopped {
        Ok(()) => journal.note(Level::Info, "stops, as it was told to"),
        Err(error) => journal.note(Level::Error, &format!("stops: {error}")),
    }
    stopped?;
    drop((engine, sends, sights, movers, reaping));
    tidying.end().await;
    store.shutdown()?;
    Ok(())
}

/// Has the directory `dir` be this release's, before the node keeps anything
/// there but the keys that `oleaph key` and `oleaph vote` made.
fn claim(dir: &Path) -> Result<(), NodeError> {
    let files = Directory::new(dir.to_owned());
    let holds = || {
        let planted = Backup::is_planted(dir).map_err(io::Error::other)?;
        Ok(planted || dir.join(REPLICAS).exists())
    };
    Ok(release::claim(&files, holds)?)
}

/// What is noted of a node that starts, listens at `addr` and was given `args`:
/// the names of its options, not their values, some of which are secret.
fn starting_as(addr: SocketAddr, args: impl Iterator<Item = String>) -> String {
    let options = args.filter(|arg| arg.starts_with("--"));
    let options = options.map(|arg| arg.split('=').next().unwrap_or("--").to_owned());
    let options: Vec<String> = options.collect();
    let (version, options) = (env!("CARGO_PKG_VERSION"), options.join(" "));
    format!("oleaph {version} starts at {addr} with {options}")
}

/// Looks `every` so often that no one waits for, as one does for the
/// [`Rounds`] of a chore. Those missed while a chore took long do not come all
/// at once after it.
fn rounds(every: Duration) -> tokio::time::Interval {
    let mut rounds = tokio::time::interval(every);
    rounds.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    rounds
}

/// Writes `text` as a line of the console's, whole: the chores say theirs
/// beside it.
async fn say(out: &mut tokio::io::Stdout, text: &str) -> io::Result<()> {
    out.write_all(format!("{text}\n").as_bytes()).await
}

/// Where what a node is told comes from.
#[derive(Debug)]
enum Commands {
    /// Its console, a command a line: it ends as the console closes.
    Console(Lines<BufReader<Stdin>>),
    /// The system, which only tells it to end.
    #[cfg(unix)]
    System { ended: Signal, broken_off: Signal },
    /// As above.
    #[cfg(not(unix))]
    System,
}

impl Commands {
    /// Those typed at the node's standard input.
    fn console() -> Self {
        Self::Console(BufReader::new(tokio::io::stdin()).lines())
    }

    /// None but to end.
    ///
    /// # Errors
    ///
    /// When the system cannot tell the node so.
    #[cfg_attr(
        not(unix),
        expect(clippy::unnecessary_wraps, reason = "other systems may refuse")
    )]
    fn none() -> io::Result<Self> {
        #[cfg(unix)]
        let system = Self::System {
            ended: signal(SignalKind::terminate())?,
            broken_off: signal(SignalKind::interrupt())?,
        };
        #[cfg(not(unix))]
        let system = Self::System;
        Ok(system)
    }

    /// The next command, or `None` once the node is to end. A call dropped
    /// before it answers takes nothing.
    ///
    /// # Errors
    ///
    /// When the console cannot be read.
    async fn next(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::Console(lines) => lines.next_line().await,
            #[cfg(unix)]
            Self::System { ended, broken_off } => {
                let _told = tokio::select! {
                    told = ended.recv() => told,
                    told = broken_off.recv() => told,
                };
                Ok(None)
            }
            #[cfg(not(unix))]
            Self::System => tokio::signal::ctrl_c().await.map(|()| None),
        }
    }
}

/// What keeps a node serving: peers and clients over QUIC, and Redis
/// clients if it serves them. Dropping it stops both.
#[derive(Debug)]
struct Serving {
    server: Server,
    redis: Option<client::Inside>,
    http: Option<client::Web>,
    postgres: Option<client::Sql>,
    s3: Option<client::Buckets>,
    desk: Option<Desk>,
    /// Keeps its chunks whole, and where their shards are.
    #[expect(dead_code, reason = "held for its drop, which stops the mending")]
    tidying: client::chunks::Tidying,
    /// Keeps what its shards' apps publish spreading to the other nodes.
    #[expect(dead_code, reason = "held for its drop, which stops the aiming")]
    aiming: client::Aiming,
    /// Runs the queries that clients send this node, and those of its
    /// operators.
    runs: Arc<client::Runs>,
    /// Notes what happens to the node, until it drops.
    noticing: JoinSet<()>,
    /// What the apps that run here log and what statements were asked, whose
    /// last is written as this drops.
    #[expect(dead_code, reason = "held for its drop, which writes the last")]
    recorded: shown::Kept,
}

impl Serving {
    /// Has the node, which `me` reaches, look at itself and at the others,
    /// note in `journal` what happens, and show it all to its operators.
    async fn look(
        &mut self,
        settings: &Settings,
        me: &Peer,
        (store, replicas, quic): (&Store, &Replicas, &Quic),
        journal: &Journal,
    ) -> Result<(), NodeError> {
        let (witness, others) = witness(settings, self, (store, replicas, quic));
        self.noticing = noticing::notice(
            Arc::clone(&witness),
            Arc::clone(&others),
            store.inbox(),
            journal.clone(),
        );
        self.desk = desk(settings, (me, self), (witness, others), quic).await?;
        Ok(())
    }

    /// Where it takes the requests of each protocol besides its own.
    fn doors(&self) -> Doors {
        let open = [
            (Protocol::Redis, self.redis()),
            (
                Protocol::Postgres,
                self.postgres.as_ref().map(client::Sql::addr),
            ),
            (Protocol::S3, self.s3.as_ref().map(client::Buckets::addr)),
        ];
        let open = open.into_iter().filter_map(|(by, at)| Some((by, at?)));
        let web = self.http.as_ref().map(client::Web::door);
        let web = web.map(|(scheme, at)| match scheme {
            client::Scheme::Http => (Protocol::Http, at),
            client::Scheme::Https => (Protocol::Https, at),
        });
        open.chain(web).collect()
    }

    /// Where it serves Redis clients, if it does.
    fn redis(&self) -> Option<SocketAddr> {
        self.redis.as_ref().map(client::Inside::addr)
    }

    /// Has `indexes` answer the searches clients ask of this node.
    fn search_with(&self, indexes: &index::Indexes) {
        self.server.search_with(Arc::new(indexes.clone()));
    }

    /// Has `words` tell clients how well texts go with words.
    fn score_with(&self, words: Words) {
        self.server.score_with(Arc::new(words));
    }

    /// Has `router` route the questions clients ask of this node.
    fn route_with(&self, router: oleaph_route::Router) {
        self.server.route_with(Arc::new(Routes(router)));
    }

    /// Has `judge`, if any, order the passages of the judged searches
    /// clients ask this node to.
    fn judge_with(&self, judge: Option<Arc<oleaph_judge::Judge>>) {
        if let Some(judge) = judge {
            self.server.judge_with(Arc::new(Judges(judge)));
        }
    }
}

/// What a node announces of itself to the meta shard once it runs: where
/// it serves Redis clients, if it does, whether it runs a judge, whether
/// it keeps pieces of chunks, and which levels it knows.
fn announcements(settings: &Settings, server: &Serving) -> VecDeque<Announcement> {
    let host = settings.redis().and_then(|redis| redis.served().host());
    let gateway = server.redis().map(|redis| {
        let gateway = Gateway::serving(settings.id(), redis, settings.listen());
        Announcement::Gateway(gateway.called(host.cloned()))
    });
    let judge = settings.judge().map_or_else(
        || Announcement::NoJudge(settings.id()),
        |launch| {
            Announcement::Judge(JudgeNode::new(
                settings.id(),
                Model::new(launch.model().to_bytes()),
            ))
        },
    );
    let keeper = settings.keeper().map_or_else(
        || Announcement::NoKeeper(settings.id()),
        |keeper| Announcement::Keeper(keeper.clone()),
    );
    let known = Known::new(settings.id(), Release::OURS, SystemTime::now());
    let known = Announcement::Release(known);
    gateway.into_iter().chain([judge, keeper, known]).collect()
}

/// Orders the passages of the judged searches clients ask this node to,
/// with its judge.
#[derive(Debug)]
struct Judges(Arc<oleaph_judge::Judge>);

impl oleaph_net::Judges for Judges {
    fn judge<'a>(
        &'a self,
        judging: &'a oleaph_client::Judging,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<Vec<oleaph_client::Placed>, String>> + Send + 'a>,
    > {
        Box::pin(async move {
            let passages: Vec<oleaph_judge::Passage<'_>> = judging
                .passages()
                .iter()
                .map(|text| oleaph_judge::Passage::new(None, text))
                .collect();
            let judged = self
                .0
                .judged(judging.question(), &passages)
                .await
                .map_err(|error| format!("the judge: {error}"))?;
            // The passages come best first, so the search's order is
            // blended back in: the judge alone pulls a strong search down.
            Ok(oleaph_judge::blended(&judged, passages.len())
                .iter()
                .filter_map(|judged| {
                    let place = u16::try_from(judged.place).ok()?;
                    Some(oleaph_client::Placed::new(place, judged.score))
                })
                .collect())
        })
    }
}

/// Routes the questions clients ask of this node among the procedures
/// of the apps installed on the replica's shard.
#[derive(Debug)]
struct Routes(oleaph_route::Router);

impl Routes {
    /// The apps installed on `replica`'s shard, with the bodies of the
    /// versions whose cards the router has not read yet.
    fn installed(&self, replica: &oleaph_net::Replica) -> Vec<oleaph_route::Installed> {
        replica.read_local(|state| {
            let kv = state.kv();
            kv.apps()
                .map(|(app, editions)| {
                    let digest = editions.live();
                    let body = (!self.0.knows(digest))
                        .then(|| kv.procedure(digest))
                        .flatten()
                        .map(|body| (body.to_vec(), kv.allowance()));
                    oleaph_route::Installed::new(app.clone(), digest, body)
                })
                .collect()
        })
    }
}

impl oleaph_net::Routing for Routes {
    fn route(&self, replica: &oleaph_net::Replica, question: &str) -> oleaph_client::Routed {
        self.0.route_installed(question, self.installed(replica))
    }

    fn procedures(&self, replica: &oleaph_net::Replica) -> Vec<oleaph_client::Procedure> {
        self.0.offered(self.installed(replica))
    }
}

/// Starts serving Redis clients from inside the node, if `settings` ask
/// for it.
async fn redis(
    settings: &Settings,
    (me, starts): (Peer, Starts<'_>),
    (server, statements): (&Server, &Arc<Statements>),
    store: &Store,
    (quic, hearers): (Quic, &client::Hearers),
) -> Result<Option<client::Inside>, NodeError> {
    let Some(redis) = settings.redis() else {
        return Ok(None);
    };
    let listener = TcpListener::bind(redis.addr()).await?;
    let (clustering, numbered) = match redis.served() {
        Served::Alone(_, numbered) => (None, numbered.clone()),
        Served::Cluster(_, host) => {
            let gateway =
                Gateway::serving(settings.id(), listener.local_addr()?, settings.listen());
            let gateway = gateway.called(host.clone());
            let clustering = client::Clustering::new(gateway, store.inbox());
            (Some(clustering), Numbered::default())
        }
    };
    let client = inside(settings, me, server, starts)?;
    let publishing = Publishing::new(settings.id(), quic, hearers);
    Ok(Some(client::Inside::start(
        listener,
        (client, Arc::clone(statements)),
        clustering,
        (numbered, redis.guarding()),
        publishing,
    )?))
}

/// What a client inside the node starts with.
#[derive(Debug, Clone, Copy)]
struct Starts<'node> {
    /// The committees of the shards it believes.
    anchors: &'node Anchors,
    /// What the node writes as where no replica of its own does.
    credentials: &'node Credentials,
}

impl<'node> Starts<'node> {
    /// From `anchors`, writing as `credentials` say.
    const fn new(anchors: &'node Anchors, credentials: &'node Credentials) -> Self {
        Self {
            anchors,
            credentials,
        }
    }
}

/// A client that reaches the cluster from inside node `me`, through
/// `server`, entering at the nodes `settings` name, from what
/// `starts` gives it.
fn inside(
    settings: &Settings,
    me: Peer,
    server: &Server,
    starts: Starts<'_>,
) -> Result<oleaph_client::Client<oleaph_net::Near, oleaph_net::Wall>, NodeError> {
    let near = server.near(settings.id());
    nearby(settings.id(), entries(settings, me), near, starts)
}

/// A client like [`inside`]'s, entering at the nodes `store` knows of too.
/// It may know of none yet: a node that was not added does not.
fn within(
    settings: &Settings,
    me: Peer,
    (store, serving): (&Store, &Serving),
    starts: Starts<'_>,
) -> Result<oleaph_client::Client<oleaph_net::Near, oleaph_net::Wall>, NodeError> {
    let mut entry = entries(settings, me);
    entry.extend(store.inbox().memberships().nodes());
    let near = serving.server.near(settings.id());
    nearby(settings.id(), entry, near, starts)
}

/// The nodes `settings` name, and this one, reached as `me`.
fn entries(settings: &Settings, me: Peer) -> BTreeMap<NodeId, Peer> {
    let peers = settings.peers().iter().cloned();
    peers.chain([(settings.id(), me)]).collect()
}

/// A client that reaches the cluster from inside node `me`, through
/// `reach`, asks that node before others, enters at the nodes `entry`, and
/// begins as `starts` says.
fn nearby<R: oleaph_client::Reach>(
    me: NodeId,
    entry: BTreeMap<NodeId, Peer>,
    reach: R,
    starts: Starts<'_>,
) -> Result<oleaph_client::Client<R, oleaph_net::Wall>, NodeError> {
    let client = oleaph_client::Client::new(
        reach,
        oleaph_net::Wall::default(),
        entry,
        oleaph_join::origin()?,
    );
    let caller = oleaph_client::Signer::key(starts.credentials.caller().clone());
    let client = client.beside(me).signing_abroad(caller);
    Ok(starts.anchors.give(client))
}

/// Starts answering HTTP requests that call apps from inside the node,
/// if `settings` ask for it, and says where it counts how it answers those
/// for pages.
async fn http(
    settings: &Settings,
    (me, starts): (Peer, Starts<'_>),
    (server, store, quic): (&Server, &Store, &Quic),
    (broadcasting, statements): (Arc<client::Broadcasting>, &Arc<Statements>),
) -> Result<(Option<client::Web>, Arc<Views>), NodeError> {
    let views = Arc::<Views>::default();
    let Some(http) = settings.http() else {
        return Ok((None, views));
    };
    let doors = client::Doors::at(http.entrances(), &settings.dir().join(CERTIFICATES)).await?;
    let client = Arc::new(inside(settings, me.clone(), server, starts)?);
    let serving = client::Serving::new(
        http.trust().clone(),
        (http.apps().cloned(), http.domains()),
        http.open().clone(),
        (
            client::publishing::Records::new(store.inbox(), quic.clone(), Arc::clone(&client)),
            services(http.services())?,
            outcall::sender(settings.models())?,
        ),
        (Arc::clone(&views), Arc::clone(statements)),
    )?;
    let way = oleaph_net::Way::Beside(server.near(settings.id()));
    let near = nearby(settings.id(), entries(settings, me), way.clone(), starts)?;
    let serving = serving.programs((near, way), settings.clients());
    let kept = http.pages().keeping(settings.dir().join(PAGES));
    let web = client::Web::start(doors, client, (serving, kept), broadcasting)?;
    Ok((Some(web), views))
}

/// What asks CI services for their keys: those that the certificates in the
/// file `vouching` vouch for too, if it is given.
fn services(vouching: Option<&Path>) -> io::Result<oleaph_publish::Web> {
    let Some(file) = vouching else {
        return oleaph_publish::Web::new();
    };
    let trusting = fs::read(file).and_then(|pem| oleaph_publish::Web::trusting(&pem));
    trusting.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", file.display())))
}

/// Starts answering the clients of `PostgreSQL` from inside the node, if
/// `settings` ask for it.
async fn postgres(
    settings: &Settings,
    (me, starts): (Peer, Starts<'_>),
    (server, statements): (&Server, &Arc<Statements>),
    (quic, hearers): (Quic, &client::Hearers),
) -> Result<Option<client::Sql>, NodeError> {
    let Some(postgres) = settings.postgres() else {
        return Ok(None);
    };
    let listener = TcpListener::bind(postgres.addr()).await?;
    let client = inside(settings, me, server, starts)?;
    let guarded = (postgres.guests().clone(), postgres.certificate().cloned());
    let hearing = (settings.id(), quic, hearers);
    let counted = (client, Arc::clone(statements));
    Ok(Some(client::Sql::start(
        listener, counted, guarded, hearing,
    )?))
}

/// Starts answering S3 requests from inside the node, signed by the keys
/// of the file `settings` name, if they ask for it.
async fn s3(
    settings: &Settings,
    (me, starts): (Peer, Starts<'_>),
    server: &Server,
) -> Result<Option<client::Buckets>, NodeError> {
    let Some(s3) = settings.s3() else {
        return Ok(None);
    };
    let keyring = fs::read_to_string(s3.keys())?
        .parse()
        .map_err(|error| NodeError::Keyring {
            path: s3.keys().to_path_buf(),
            error,
        })?;
    let listener = TcpListener::bind(s3.addr()).await?;
    let client = inside(settings, me, server, starts)?;
    Ok(Some(client::Buckets::start(listener, client, keyring)?))
}

/// What sees how the node of `serving` fares, which tells the others of it from
/// now on, and what asks them the same.
fn witness(
    settings: &Settings,
    serving: &Serving,
    (store, committees, quic): (&Store, &Replicas, &Quic),
) -> (Arc<Witness>, Arc<Others>) {
    let witness = Arc::new(Witness::new(
        (settings.id(), settings.dir(), settings.upkeep().reserve()),
        store.inbox(),
        committees.clone(),
    ));
    let telling: Arc<dyn Telling> = Arc::<Witness>::clone(&witness);
    serving.server.tell_with(telling);
    let others = Others::start(Arc::clone(&witness), quic.clone());
    (witness, Arc::new(others))
}

/// Starts serving the console of the node of `serving` to browsers, which tells
/// what was `seen`, if `settings` ask for it.
async fn desk(
    settings: &Settings,
    (me, serving): (&Peer, &Serving),
    seen: (Arc<Witness>, Arc<Others>),
    quic: &Quic,
) -> Result<Option<Desk>, NodeError> {
    let Some(addr) = settings.console() else {
        return Ok(None);
    };
    let vouching = settings.http().and_then(|http| http.services());
    let listener = TcpListener::bind(addr).await?;
    let open = settings.http().into_iter().flat_map(Http::open);
    let open = open.filter(|(door, _)| *door == Door::Queries);
    let open = open.map(|(_, name)| name.clone()).collect();
    let graphs = Graphs::new(Arc::clone(&serving.runs), open);
    let view = View::new(
        (settings.id(), me, settings.dir()),
        serving.doors(),
        seen,
        (
            quic.clone(),
            client::installing::linking::authorities(vouching)?,
        ),
        (Makers::new()?, graphs),
    );
    Ok(Some(Desk::start(listener, settings.dir(), view)?))
}

/// Has each shard follow its registry, or else the shards it believes, and finds
/// the shards node `me` should hold a replica of that came of those and it missed.
async fn follow_all(net: Net<'_>, replicas: &Replicas, me: NodeId) -> Vec<lineage::Adoption> {
    let committees = replicas.all();
    let mut missed = Vec::new();
    for (shard, replica) in &committees {
        if replica.terms().following().is_some() {
            drop(follow::follow(net, &committees, *shard).await);
        } else {
            follow::heed(net, &committees, replica).await;
        }
        missed.extend(lineage::missed(net, &committees, *shard, me).await);
    }
    missed
}

/// Those of `shards` that split once they are too large. One among `shared`
/// never does: what it keeps is not for its keys' order to divide.
fn divisible<'shards>(
    shards: impl Iterator<Item = &'shards ShardId>,
    shared: &BTreeMap<ShardId, Keeps>,
) -> BTreeSet<ShardId> {
    shards
        .filter(|shard| !shared.contains_key(shard))
        .copied()
        .collect()
}

/// Has each of `shared`, the shards many spaces share and their
/// directories, take what the others prove for it.
async fn carry_all(net: Net<'_>, replicas: &Replicas, shared: &BTreeMap<ShardId, Keeps>) {
    let committees = replicas.all();
    for (shard, keeps) in shared {
        // An errand not brought is brought on a later round.
        drop(errand::carry(net, &committees, (*shard, keeps)).await);
    }
}

/// What a node left undone that did not take on a new shard.
const UNSTARTED: &str = "a new shard did not start";

/// How often the node looks for replicas of BFT shards that stopped.
const ATTENDED: Duration = Duration::from_secs(1);

/// Starts a replica of the shard `born` among `replicas`, as
/// [`Lineage::bear`] does, unless it is one that could not be kept.
fn bear(lineage: &mut Lineage, born: Born, replicas: &Replicas) -> Result<Taken, NodeError> {
    lineage.bear(&born?, replicas)
}

/// Tells, on stderr and in the node's log, why what the node was to do about a shard that came of
/// another failed, if it did, after `what` it left undone: it does it as it
/// starts again.
async fn tell<T>((what, done): (&str, Result<T, NodeError>)) -> io::Result<()> {
    if let Err(error) = done {
        complain(&format!("{what}: {error}")).await?;
    }
    Ok(())
}

/// Notes in `journal` what became of the replicas of BFT shards, as `told`
/// says. What an operator has to look into goes to stderr too, which has the
/// journal note it.
async fn note(told: Vec<Told>, journal: &Journal) -> io::Result<()> {
    for (level, what) in told {
        if level == Level::Error {
            complain(&what).await?;
        } else {
            journal.note(level, &what);
        }
    }
    Ok(())
}

/// Records each space of `chartered` in the meta shard, and returns
/// those to try again: the ones the meta shard could not be asked about,
/// from here or yet. A charter the meta shard refuses is told on stderr.
async fn record(
    store: &Store,
    quic: &Quic,
    chartered: Vec<Chartered>,
) -> io::Result<Vec<Chartered>> {
    let mut left = Vec::new();
    for space in chartered {
        match space::charter(store, quic, space.clone()).await {
            Ok(_) => {}
            Err(error @ (Uncreated::Taken(_) | Uncreated::Spent)) => {
                let name = space.name();
                complain(&format!(
                    "the space {name} of a charter is not recorded: {error}"
                ))
                .await?;
            }
            Err(_) => left.push(space),
        }
    }
    Ok(left)
}

/// What a node that starts the replicas of `charters` tells its operator on
/// stderr of a socket that is `cramped`: only a committee fills one.
fn told_of_room(charters: &[PathBuf], cramped: Option<impl fmt::Display>) -> Option<String> {
    let cramped = cramped.filter(|_| !charters.is_empty())?;
    Some(cramped.to_string())
}

/// A node that opened.
struct Opened {
    store: Store,
    quic: Quic,
    server: Serving,
    /// Its replicas of BFT shards.
    replicas: Replicas,
    /// What starts the replicas of the shards that come of them.
    lineage: Lineage,
    /// Where the node hears of those shards.
    born: mpsc::UnboundedReceiver<Born>,
    /// The spaces its charters make, which the meta shard is yet to
    /// record.
    unrecorded: Vec<Chartered>,
    anchors: Anchors,
    /// The chunks it keeps beside its replicas.
    chunks: Arc<client::chunks::Chunks>,
    /// How it answers the requests for the apps' pages.
    views: Arc<Views>,
    /// Where the others reach it, and by which key they know it.
    me: Peer,
    /// What to say of what it was restored from.
    said: Vec<String>,
    /// Where what happens to it is noted.
    journal: Journal,
    /// The memory its keys may take together.
    allowance: Allowance,
}

/// How long the node's replicas wait for others, and how much of their logs
/// they keep for what is archived.
fn timing(settings: &Settings) -> oleaph_raft::Settings {
    let timing = oleaph_raft::Settings::default().awaiting(settings.waiting());
    match (settings.archive(), NonZeroU64::new(archive::KEPT)) {
        (Some(_), Some(bytes)) => timing.trailing(bytes),
        (Some(_) | None, _) => timing,
    }
}

/// Where `member`, the node itself, takes what others send. The operator is
/// told if it has too little room for that.
async fn bound(settings: &Settings, member: &Member) -> Result<Endpoint, NodeError> {
    let peers = settings.peers().iter();
    let bootstrap = peers.map(|(id, peer)| (*id, peer.key().clone()));
    let endpoint = Endpoint::bind(settings.listen(), member.secret(), bootstrap.collect())?;
    if let Some(told) = told_of_room(settings.charters(), endpoint.cramped()) {
        complain(&told).await?;
    }
    Ok(endpoint
        .with_clients(settings.clients().to_vec())
        .with_guests(settings.guests()))
}

/// How the node of `credentials` runs its replicas of BFT shards.
fn hosting(
    settings: &Settings,
    credentials: Credentials,
    (quic, tidings, allowance): (Quic, Tidings, Allowance),
) -> Hosting {
    let trail = settings.archive().and(NonZeroU64::new(archive::KEPT));
    Hosting::new(credentials, quic, tidings, allowance)
        .trailing(trail)
        .running(levels::running(settings.dir()))
}

async fn open(
    settings: &Settings,
    secret: NodeSecret,
    credentials: &Credentials,
) -> Result<Opened, NodeError> {
    speak(settings.dir())?;
    let (mut recorded, statements) = shown::Kept::open(settings.dir())?;
    let journal = recorded.journal();
    let member = Member::new(settings.id(), secret);
    let endpoint = bound(settings, &member).await?;
    let quic = endpoint.transport();
    let replicas = Replicas::default();
    let cradles = Cradles::from(settings.dir().join(REPLICAS));
    let (nursery, born) = Nursery::open(cradles.clone())?;
    let hearers = Arc::new(client::Hearers::default());
    let broadcasting = client::Broadcasting::new(settings.id(), quic.clone(), &hearers);
    let broadcasting = Arc::new(broadcasting);
    let tidings =
        Tidings::new(Arc::new(nursery)).posting(Arc::<client::Broadcasting>::clone(&broadcasting));
    let allowance = charter::allowance(settings.upkeep().memory());
    let with = (quic.clone(), tidings, allowance.clone());
    let hosting = hosting(settings, credentials.clone(), with);
    let mut seats = Vec::new();
    let (mut chartered, mut kept, mut said) = (Vec::new(), Vec::new(), Vec::new());
    for path in settings.charters() {
        kept.push(Charter::read(path)?);
        let started = seated(path, settings, hosting.clone()).await?;
        seats.push(started.seat);
        chartered.extend(started.chartered);
        said.extend(started.said);
    }
    let anchors = Anchors::read(Some(settings.dir()), settings.trusted(), &kept)?;
    let starts = Starts::new(&anchors, credentials);
    let mut lineage = Lineage::new(cradles, credentials.votes().clone(), seats);
    lineage.restart(&replicas)?;
    note(lineage.told(), &journal).await?;
    let endpoint = endpoint.with_bft(replicas.clone());
    let me = member.peer(endpoint.local_addr()?);
    said.extend(restored(settings, &me).await?);
    let store = Store::open(
        member.at(me.addr()),
        settings.dir(),
        timing(settings),
        endpoint.transport(),
    )?;
    if unpeered(settings, &store) {
        store.shutdown()?;
        return Err(NodeError::Unpeered);
    }
    let _already = oleaph_storage::fetch_modules_with(Arc::new(FromMeta(store.inbox())));
    let server = endpoint.serve(store.inbox())?;
    let chunks = holding(settings, &server)?;
    let within = || inside(settings, me.clone(), &server, starts);
    let tidying = Arc::clone(&chunks).tidy(settings.id(), within()?);
    let runs = client::Runs::on(&server, within()?, Arc::clone(&statements));
    server.hear_with(Arc::<client::Hearers>::clone(&hearers));
    let hearing = (quic.clone(), hearers.as_ref());
    let counted = (&server, &statements);
    let from = || (me.clone(), starts);
    let redis = redis(settings, from(), counted, &store, hearing.clone()).await?;
    store.herald_with(Arc::<client::Broadcasting>::clone(&broadcasting));
    let aiming = Arc::clone(&broadcasting).aiming(within()?);
    let held = (&server, &store, &quic);
    let telling = (broadcasting, &statements);
    let (http, views) = http(settings, from(), held, telling).await?;
    let postgres = postgres(settings, from(), counted, hearing).await?;
    let s3 = s3(settings, from(), &server).await?;
    begin(settings, &store, me.clone())?;
    server.log_with(Arc::new(
        recorded.tend((store.inbox(), quic.clone()), &replicas),
    ));
    let mut server = Serving {
        server,
        redis,
        http,
        postgres,
        s3,
        desk: None,
        tidying,
        aiming,
        runs,
        noticing: JoinSet::new(),
        recorded,
    };
    server
        .look(settings, &me, (&store, &replicas, &quic), &journal)
        .await?;
    Ok(Opened {
        store,
        quic,
        server,
        replicas,
        lineage,
        born,
        unrecorded: chartered,
        anchors,
        chunks,
        views,
        me,
        said,
        journal,
        allowance,
    })
}

/// The chunks of the node's bodies and objects, which `server` hands to those
/// who ask.
fn holding(settings: &Settings, server: &Server) -> io::Result<Arc<client::chunks::Chunks>> {
    let chunks = Arc::new(client::chunks::Chunks::open(
        &settings.dir().join(bodies::CHUNKS),
        settings.keeper().map_or(Offer::NoRoom, |_| Offer::Room),
    )?);
    server.hold_with(Arc::<client::chunks::Chunks>::clone(&chunks));
    Ok(chunks)
}

/// Whether the node waits for what never comes. One that waits to be added
/// trusts only its peers until then: with none, no charter and nothing kept in
/// `store`, it would turn every leader down.
fn unpeered(settings: &Settings, store: &Store) -> bool {
    let alone = settings.peers().is_empty() && settings.charters().is_empty();
    matches!(settings.start(), Start::Wait) && alone && store.replicas().is_empty()
}

/// Founds the cluster with node `me` and its peers in `store`, if `settings`
/// say so.
fn begin(settings: &Settings, store: &Store, me: Peer) -> Result<(), NodeError> {
    match settings.start() {
        Start::Found => {
            let voters = settings
                .peers()
                .iter()
                .cloned()
                .chain([(settings.id(), me)]);
            // A node that founded the cluster before holds a shard already.
            match store.found(voters) {
                Ok(()) | Err(oleaph_raft::Error::Initialized) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Start::Wait | Start::Restore(_) | Start::Rewind(..) => {}
    }
    Ok(())
}

/// A BFT shard that a charter names.
struct Seated {
    seat: Seat,
    /// The space the charter makes, if it makes one.
    chartered: Option<Chartered>,
    /// What to say of what it starts from.
    said: Option<String>,
}

/// Seats this node, whose replicas run on `hosting`, at the BFT shard the
/// charter at `path` names, with the chunks of large objects that lie beside
/// that.
async fn seated(path: &Path, settings: &Settings, hosting: Hosting) -> Result<Seated, NodeError> {
    let charter = |error| oleaph_charter::Error::Charter {
        path: path.to_owned(),
        error,
    };
    let parsed = Charter::read(path)?;
    if let Some(archive) = settings.archive() {
        parsed.check_archive(archive.days()).map_err(charter)?;
    }
    let shard = parsed.shard();
    let dir = settings.dir().join(REPLICAS).join(shard.get().to_string());
    let chartered = parsed.chartered();
    // One that ran before holds what it started from, or let it go.
    let founding = if dir.exists() {
        None
    } else {
        founding::state_of(&parsed, path, settings.id())?
    };
    let said = match &founding {
        Some(founding) => {
            let depot = Depot::open(settings.dir().join(bodies::CHUNKS))?;
            let missing = founding::unstash(founding, &parsed, path, &depot).await;
            founding::without(shard, missing.map_err(Unfounded::from)?)
        }
        None => None,
    };
    let seat = Seat::new(parsed, path.to_owned(), hosting).map_err(charter)?;
    Ok(Seated {
        seat,
        chartered,
        said,
    })
}

/// Plants what `settings` have the node, reached as `me`, found a new
/// cluster from, if anything: what to say of it. A node that did so before
/// goes on from what it holds.
async fn restored(settings: &Settings, me: &Peer) -> Result<Vec<String>, NodeError> {
    let (dir, node, me) = (settings.dir(), settings.id(), me.clone());
    if matches!(settings.start(), Start::Restore(_) | Start::Rewind(..))
        && let Some(archive) = settings.archive()
        && !Backup::is_planted(dir)?
        && !archive.place().open()?.is_empty()?
    {
        return Err(NodeError::Archived);
    }
    let (lost, from) = match settings.start() {
        Start::Restore(from) => (restore::backup(from, dir, node, me).await?, "backup"),
        Start::Rewind(from, at) => {
            let lost = restore::rewound(&from.read()?, *at, dir, node, me).await?;
            (lost, "archive")
        }
        Start::Wait | Start::Found => return Ok(Vec::new()),
    };
    let lost = NonZeroUsize::new(lost).map(|lost| {
        format!("restored but for {lost} chunks of large objects, which the {from} lacks")
    });
    Ok(lost.into_iter().collect())
}

/// Proofs of what the registry `shard` follows lists for it that
/// `takes`: from this node's own replica of the registry, among
/// `committees` with its replica of `shard`, if it keeps one whose proofs
/// it takes, or else from a member of the registry's committee that
/// `shard`'s terms believe, reached through `net`.
pub(crate) async fn listed(
    net: Net<'_>,
    committees: &Committees,
    shard: ShardId,
    takes: impl Fn(&Listed) -> bool + Send + Sync,
) -> Option<Listed> {
    let terms = committees.get(&shard)?.terms();
    let (registry, _version) = terms.following()?;
    let spans = Listings::new().spans(shard).into_iter();
    let windows: Vec<_> = spans.map(Window::from).collect();
    let own = committees
        .get(&registry)
        .and_then(|source| source.listed(&windows))
        .filter(&takes);
    if own.is_some() {
        return own;
    }
    let members = terms.believes(registry)?.committee().members();
    client(net)
        .listed(registry, members, (windows, Deadline::ZERO), takes)
        .await
}

/// How a node reaches others: the nodes its store knows of and the
/// committees its anchors lead to, through its endpoint.
pub(crate) type Net<'node> = (&'node Store, &'node Quic, &'node Anchors);

/// A client that reaches others through `net`.
#[must_use]
pub(crate) fn client(net: Net<'_>) -> oleaph_client::Client<Quic, oleaph_net::Wall> {
    // It starts no transaction, so its ids need no origin.
    starting(net, 0)
}

/// A client like [`client`] that starts transactions, under ids no other
/// client picks, but by chance.
pub(crate) fn transacting(
    net: Net<'_>,
) -> Result<oleaph_client::Client<Quic, oleaph_net::Wall>, NodeError> {
    Ok(starting(net, oleaph_join::origin()?))
}

/// A client that reaches others through `net`, and numbers its
/// transactions from `origin`.
fn starting(
    (store, quic, anchors): Net<'_>,
    origin: u64,
) -> oleaph_client::Client<Quic, oleaph_net::Wall> {
    anchors.give(oleaph_client::Client::new(
        quic.clone(),
        oleaph_net::Wall::default(),
        store.inbox().memberships().nodes(),
        origin,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::num::NonZeroU64;
    use std::path::PathBuf;
    use std::time::Duration;

    use oleaph_bft::Shared;
    use oleaph_charter::Keeps;
    use oleaph_meta::tenants::Tenants;
    use oleaph_raft::{Peer, Waiting};
    use oleaph_shard::ShardId;

    use super::{archive, divisible, timing, told_of_room, url_of};
    use crate::args::{Invocation, parse};

    #[test]
    fn clients_on_this_machine_connect_to_a_node_that_listens_everywhere() {
        let key = oleaph_crypto::NodeSecret::from_seed([1; 32]).transport_key();
        for (listens, at) in [
            ("0.0.0.0:7000", "127.0.0.1:7000"),
            ("[::]:7000", "[::1]:7000"),
            ("10.1.2.3:7000", "10.1.2.3:7000"),
            ("[fd00::1]:7000", "[fd00::1]:7000"),
        ] {
            let me = Peer::new(listens.parse().unwrap(), key.clone());
            let url = url_of(&me).to_string();
            assert!(url.ends_with(&format!("@{at}")), "{url}");
        }
    }

    #[test]
    fn replicas_wait_as_told_and_keep_logs_for_an_archive_alone() {
        let told = |more: &str| {
            let line = format!("run --id 1 --dir d --listen [::1]:1 {more}");
            match parse(line.split_whitespace().map(str::to_owned)) {
                Ok(Invocation::Run(settings)) => timing(&settings),
                parsed => panic!("{parsed:?}"),
            }
        };
        let usual = oleaph_raft::Settings::default();
        assert_eq!(told(""), usual);
        let awake = Waiting::Awake(Duration::from_micros(100));
        assert_eq!(told("--awake 100"), usual.awaiting(awake));
        let kept = NonZeroU64::new(archive::KEPT).unwrap();
        assert_eq!(told("--archive a"), usual.trailing(kept));
    }

    #[test]
    fn only_a_node_of_a_committee_tells_of_a_cramped_socket() {
        let charters = [PathBuf::from("charter")];
        let told = told_of_room(&charters, Some("little room"));
        assert_eq!(told.as_deref(), Some("little room"));
        assert_eq!(told_of_room(&[], Some("little room")), None, "no committee");
        assert_eq!(told_of_room(&charters, None::<&str>), None, "room enough");
    }

    #[test]
    fn a_node_that_starts_tells_its_options_but_not_their_values() {
        let addr = "127.0.0.1:7".parse().unwrap();
        let args = ["oleaph", "run", "--id", "1", "--key=s3cret", "x"];
        let said = super::starting_as(addr, args.map(str::to_owned).into_iter());
        assert!(
            said.ends_with(" starts at 127.0.0.1:7 with --id --key"),
            "{said}"
        );
    }

    #[test]
    fn a_shard_splits_unless_spaces_share_it_or_it_lists_them() {
        let [ledger, directory, east] = [40, 90, 91].map(ShardId::new);
        let shared = BTreeMap::from([
            (directory, Keeps::Directory(Tenants::new([]))),
            (east, Keeps::Shared(Shared::new(directory))),
        ]);
        let divided = divisible([ledger, directory, east].iter(), &shared);
        assert_eq!(divided, BTreeSet::from([ledger]));
    }
}
