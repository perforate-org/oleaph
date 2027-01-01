//! What a client asks a node, how both are encoded, and how a node answers
//! from its replica of a shard.
//!
//! ```text
//! request = 1 map | 2 shard u64 call | 4 share space u32 sharing
//! call    = 1 begin | 2 get version bytes(key) | 3 scan version span
//!         | 4 propose bytes(command) | 5 submit bytes(order)
//!         | 6 status id[32] u64(expiry) | 7 certified call
//!         | 9 txn u128(id) u8(1 prepared, 2 decided, 3 any) | 10 grounded bytes(command) count u32 bytes(proof)*
//!         | 11 listed count u32 span* | 12 successions u64(epoch) | 13 reshaped
//!         | 14 parcel version span | 15 digests span
//!         | 30 graph as-of (as `remote/as_of.rs` writes them)
//!         | 27 share sharing (as `remote/chunk/share.rs` writes it)
//!         | 38 run bytes(queries) | 41 lacking bytes(app) count u32 digest[20]*
//!         | 42 part digest[20]
//! reply   = 1 map registry count u32 (node u64 peer)*
//!         | 2 begun shard version | 3 value option(bytes)
//!         | 4 entries count u32 (bytes bytes)* | 5 applied outcome
//!         | 6 not-leader option(u64) | 7 discarded option(u64)
//!         | 8 misrouted shard | 9 refused abort | 10 no-replica
//!         | 11 failed bytes(utf-8) | 12 status status
//!         | 13 certified bytes(certified) | 14 uncertified
//!         | 16 listed bytes | 17 successions bytes
//!         | 18 reshaped bytes | 19 parcel option(parcel)
//!         | 20 digests count u32 digest[32]*
//!         | 31 held name[32] | 32 shares
//!         | 34 graph found | 35 unsettled | 41 ran bytes(report)
//!         | 45 proof (as `remote/chunk/sample.rs` writes it)
//!         | 46 lacking count u32 lacked*
//!         | 47 part option(bytes)
//! status  = 0 applied outcome | 1 misrouted shard | 2 unapplied
//!         | 3 forbidden | 4 pending | 5 expired | 6 forgotten | 7 ungrounded
//! option(x) = 0 | 1 x
//! ```
//!
//! An `order` is an ingress its sender signed, as a Byzantine fault
//! tolerant shard's ledger reads it, and `id` and `expiry` name one. A
//! `certified` call is a begin, get, scan, status or txn. A `proof` is a
//! `certified` reply's bytes. The `certified` a
//! reply carries is as `oleaph_bft`'s `Certified` encodes it.
//!
//! `registry`, `peer`, `shard`, `span`, `command`, `outcome`, `abort` and
//! `parcel` are as [`Registry::encode`], [`Peer::encode`],
//! [`Shard::encode`], [`Span::encode`], [`Command::encode`],
//! [`Outcome::encode`], [`Abort::encode`] and [`Parcel::encode`] write
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{FastId, GivenUp, NodeId, Peer, Wait, Witnessed};
use oleaph_feed::History;
use oleaph_graph::{Finding, GraphRead};
use oleaph_meta::{Left, Registry};
use oleaph_rollout::Rollout;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, AppName, Command, Deadline, Digest, Editions, End, Fate, Hit, KeyValue, Lock, MessageId,
    Outcome, Parcel, ParcelDigest, Prefix, Quota, Readiness, Shown, Span, Stage, TxnId, Unsettled,
    Version, Window, WriteBatch,
};
use oleaph_turns::Sender;

mod answering;
mod as_of;
mod chunk;
#[cfg(feature = "json")]
pub mod json;
mod locked;
mod moving;
mod places;
mod procedure;
mod search;

pub use self::answering::as_of::unsettled;
pub(crate) use self::answering::calling::holding::Asked;
pub use self::answering::calling::holding::{Grasp, Holding};
pub(crate) use self::answering::calling::late;
pub use self::answering::history::Since;
use self::answering::history::{put_history, read_history};
#[cfg(feature = "bft")]
pub(crate) use self::answering::live::Ground;
pub use self::answering::live::{
    Applied, Changes, Findings, Heed, Kept, Live, MOST_LEFT, Read, Told, Until, What,
};
pub use self::answering::mails::{MailPlace, Sought};
pub use self::answering::parting::{Parted, Parting};
pub use self::answering::publishing::{Noted, Publishing};
#[cfg(not(feature = "bft"))]
use self::answering::query;
pub(crate) use self::answering::query::is_told;
pub use self::answering::query::{Faced, Query};
pub use self::answering::rehearse::{Rehearsal, Rehearse, Rehearsed};
use self::answering::shown;
pub use self::answering::status::Status;
pub use self::answering::tried::stopped::Stopped;
pub use self::answering::{answer, answer_indexed};
#[cfg(feature = "bft")]
pub(crate) use self::answering::{propose, query};
pub(crate) use self::as_of::Reached;
pub use self::as_of::{AsOf, Look, Mind, Sight, Walk, Walked};
pub use self::chunk::sample::{Leaf, Proof};
pub(crate) use self::chunk::share::Gathered;
pub use self::chunk::share::{NotAPart, Part, Piece, Share, Sharing};
pub use self::chunk::{Chunk, ChunkName, MOST_CHUNK, NotAChunkName};
pub use self::moving::{Moved, Moving};
use self::places::Body;
pub use self::places::{
    Ask, Indexed, Indexing, Known, MOST_RANKED, Place, Ranked, Ranking, Slice, Sliced, Slicing,
    Sorted, Standing,
};
pub use self::places::{Fit, Fits, ModelDigest, Swept, Wording};
pub use self::procedure::{Asking, Chosen, MOST_PROCEDURES, Procedure, Routed};
pub use self::search::{
    ASKED_PASSAGES, Answered, Depth, JUDGE_PATIENCE, Judging, MOST_JUDGED, Placed, Quality, Search,
    UnknownQuality,
};

const MAP: u8 = 1;
const SHARD: u8 = 2;
const JUDGE: u8 = 3;
const SHARE: u8 = 4;

const BEGIN: u8 = 1;
const GET: u8 = 2;
const SCAN: u8 = 3;
const PROPOSE: u8 = 4;
const SUBMIT: u8 = 5;
const STATUS: u8 = 6;
const CERTIFY: u8 = 7;
const TXN: u8 = 9;
const GROUNDED: u8 = 10;
const LIST: u8 = 11;
const SUCCEED: u8 = 12;
const RESHAPE: u8 = 13;
const PARCEL: u8 = 14;
const DIGESTS: u8 = 15;
const LATEST: u8 = 16;
const ACCEPT: u8 = 17;
const WITNESS: u8 = 18;
const LATEST_RANGE: u8 = 19;
const LATEST_RANKING: u8 = 20;
const LATEST_INDEXING: u8 = 21;
const AWAIT: u8 = 22;
const SEARCH: u8 = 23;
const WATCH: u8 = 24;
const ROUTE: u8 = 25;
const CARDS: u8 = 26;
const SHARED: u8 = 27;
const LATEST_GRAPH: u8 = 29;
const AS_OF: u8 = 30;
const MOVING: u8 = 31;
const QUERY: u8 = 32;
const FACE: u8 = 33;
const REHEARSE: u8 = 34;
const DELIVER: u8 = 35;
const READINESS: u8 = 36;
const LATEST_SLICE: u8 = 37;
const RUN: u8 = 38;
const FATE: u8 = 39;
pub(in crate::remote) const LOCKED: u8 = 40;
const PARTING: u8 = 41;
const EDITIONS: u8 = 42;
const WORDS: u8 = 43;
const ROLLOUT: u8 = 44;
const WITHIN: u8 = 45;
const PUBLISH: u8 = 46;
const MAILS: u8 = 47;
const LIVE: u8 = 48;
const HISTORY: u8 = 49;
const STORED: u8 = 50;
pub(in crate::remote) const HOLD: u8 = 51;

const MAPPED: u8 = 1;
const BEGUN: u8 = 2;
const VALUE: u8 = 3;
const ENTRIES: u8 = 4;
const APPLIED: u8 = 5;
const NOT_LEADER: u8 = 6;
const DISCARDED: u8 = 7;
const MISROUTED: u8 = 8;
const REFUSED: u8 = 9;
const NO_REPLICA: u8 = 10;
const FAILED: u8 = 11;
const STATUSED: u8 = 12;
const CERTIFIED: u8 = 13;
const UNCERTIFIED: u8 = 14;
const LISTED: u8 = 16;
const SUCCEEDED: u8 = 17;
const RESHAPED: u8 = 18;
const PARCELED: u8 = 19;
const DIGESTED: u8 = 20;
const VALUES: u8 = 21;
const APPENDED: u8 = 22;
const WITNESSED: u8 = 23;
const RANKED: u8 = 24;
const INDEXED: u8 = 25;
const STATUSES: u8 = 26;
const FOUND: u8 = 27;
const ROUTED: u8 = 28;
const PROCEDURES: u8 = 29;
const JUDGED: u8 = 30;
const HELD: u8 = 31;
const SHARES: u8 = 32;
const GRAPH: u8 = 33;
const THEN: u8 = 34;
const UNSETTLED: u8 = 35;
const MOVED: u8 = 36;
const FACED: u8 = 37;
const REHEARSED: u8 = 38;
const READIED: u8 = 39;
const SLICE: u8 = 40;
const RAN: u8 = 41;
const BESIDE: u8 = 42;
const FATED: u8 = 43;
pub(in crate::remote) const LOCKS: u8 = 44;
const PROOF: u8 = 45;
const PARTED: u8 = 46;
const KEPT: u8 = 47;
const TOO_LARGE: u8 = 48;
const WORDED: u8 = 49;
const ROLLED: u8 = 50;
const NOTED: u8 = 51;
const TOLD: u8 = 52;
const TRACED: u8 = 53;
const STOPPED: u8 = 54;
const GRASPED: u8 = 55;

/// The tag of [`Wait::Appended`].
const APPENDED_FIRST: u8 = 0;
/// The tag of [`Wait::Applied`].
const APPLIED_FIRST: u8 = 1;

/// The most voters a [`Reply::Appended`] names.
const MOST_VOTERS: usize = 1 << 8;

/// The most writes a [`Call::Accept`] names as given up on: those within
/// the window below the write, as a client names no more.
const MOST_GIVEN_UP: u64 = FastId::WINDOW;

/// The most windows one [`Call::Listed`] names: as many proofs as a
/// listing holds.
pub(crate) const MAX_WINDOWS: usize = 16;

/// The most ingresses one [`Call::Watch`] watches: as many as one signed
/// batch carries.
pub(crate) const MOST_WATCHED: usize = 256;

#[cfg(feature = "bft")]
const _: () = assert!(
    MOST_WATCHED == oleaph_bft::SignedBatch::MAX,
    "a client watches for each ingress of a batch it signed"
);

/// The most keys a [`Call::Latest`] reads.
pub const MOST_LATEST: usize = 1 << 10;

/// The most bytes of entries that one shard answers a call's [`Look::Sweep`]
/// with, but for the entry that comes to more.
pub(crate) const MOST_SWEPT: u64 = 1 << 18;

pub(crate) const NONE: u8 = 0;
pub(crate) const SOME: u8 = 1;

/// What a client asks a node.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Request {
    /// Where the shards are: the registry, as the meta shard's leader
    /// holds it, and how to reach the nodes this node knows of.
    Map,
    /// A call on this node's replica of a shard.
    Shard(ShardId, Call),
    /// The passages of a judged search, for this node's judge to order: a
    /// [`Reply::Judged`].
    Judge(Judging),
    /// What to do about a chunk of the space, whether or not the node
    /// holds a replica of any shard of it: a keeper holds none, and one whose
    /// replica left may be the only one that has the chunk still. A node that
    /// keeps no chunks answers [`Reply::NoReplica`].
    Share(SpaceId, Sharing),
}

/// How long a call takes where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// As long as a read of a few keys, or a write.
    Moments,
    /// As long as an app runs that only reads, until its fuel is burned, or as
    /// a transaction of many writes.
    Long,
}

/// A call on a replica of one shard, which its leader answers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Call {
    /// The shard as it is now, and the newest version it applied: where a
    /// transaction starts reading.
    Begin,
    /// The value of a key at a version.
    Get {
        /// The version to read.
        at: Version,
        /// The key.
        key: Vec<u8>,
    },
    /// The values of keys as of the newest version the replica applied,
    /// all at that one version: [`Call::Get`] at the version
    /// [`Call::Begin`] gives, in one round. A [`Reply::Values`], in the
    /// keys' order; at most [`MOST_LATEST`] keys, whose values fit the
    /// quota, or it is refused ([`TooMuch`](oleaph_storage::Failure::TooMuch)). Members of a committee
    /// may each have applied another version, so a client reads such a
    /// shard with the other two.
    Latest(Vec<Vec<u8>>, Quota),
    /// What a key holds as of the newest version a member applied, as the
    /// shard stores it ([`Stored`](oleaph_storage::Stored)): with how long it
    /// lives. A [`Reply::Values`] of one, which a member of a committee
    /// proves. A crash fault tolerant shard's leader says as much by its own
    /// clock, to a script that asks for both.
    Stored(Vec<u8>),
    /// The entries a window asks for as of the newest version the replica
    /// applied, in its order: [`Call::Scan`] at the version
    /// [`Call::Begin`] gives, in one round, as [`Call::Latest`] reads
    /// keys. A [`Reply::Entries`]. A crash fault tolerant shard's leader
    /// answers it.
    LatestRange(Window),
    /// A read of a sorted set as of the newest version the replica
    /// applied, as [`Call::LatestRange`] reads a window. A
    /// [`Reply::Ranked`]. A crash fault tolerant shard's leader answers it.
    LatestRanking(Ranking),
    /// A read of a list as of the newest version the replica applied, as
    /// [`Call::LatestRanking`] reads a sorted set. A [`Reply::Indexed`].
    /// A crash fault tolerant shard's leader answers it.
    LatestIndexing(Indexing),
    /// A read of the keys of a span by their places as of the newest
    /// version the replica applied, as [`Call::LatestRange`] reads
    /// them. A [`Reply::Slice`]. A crash fault tolerant shard's leader
    /// answers it.
    LatestSlice(Span, Slicing),
    /// A read of a vertex in the shard's graph as of the
    /// newest command the replica applied. A [`Reply::Graph`]. A crash
    /// fault tolerant shard's leader answers it.
    LatestGraph(GraphRead),
    /// Reads of vertices in the shard's graph, all as of one
    /// moment: a [`Reply::AsOf`]. Reads of several shards as of
    /// one moment see one state of the whole graph.
    AsOf(AsOf),
    /// What the replica has of a span on its way from one crash fault
    /// tolerant shard to another: a [`Reply::Moved`].
    Moving(Moving),
    /// What became of the transaction across shards that holds a lock on
    /// another shard, which this shard is the primary of: a
    /// [`Reply::Fate`]. It changes nothing. A crash fault tolerant shard's
    /// leader answers it; one of a committee proves as much
    /// ([`Call::Txn`]).
    Fate(Lock),
    /// The keys in these spans that transactions across shards prepared
    /// here are to change: a [`Reply::Locked`]. Any replica answers it, and
    /// proves nothing.
    Locked(Vec<Span>),
    /// What [`Call::Latest`] reads of `keys`, once one of them holds a
    /// value, or once `within` passed: a [`Reply::Values`]. The leader
    /// keeps the caller waiting outside the shard's history, so a new
    /// leader knows nothing of it, and the caller asks again. A crash
    /// fault tolerant shard's leader answers it.
    Await {
        /// The keys, at most [`MOST_LATEST`].
        keys: Vec<Vec<u8>>,
        /// How long the leader waits, at most.
        within: Duration,
    },
    /// The entries a window asks for at a version, in its order.
    Scan {
        /// The version to read.
        at: Version,
        /// The entries to read.
        window: Window,
    },
    /// Replicate and apply a command.
    Propose(Command),
    /// What whoever makes a call of an app that touches several shards asks
    /// about the keys it touches on this one, as it awaits an answer: a
    /// [`Reply::Grasped`], or what its write came to. A crash fault tolerant
    /// shard's leader answers it.
    Hold(Box<Holding>),
    /// Decide on an ingress its sender signed, as a Byzantine fault
    /// tolerant shard's ledger reads it, and say what became of it.
    Submit(Vec<u8>),
    /// What became of an ingress, as of the last block the replica
    /// decided.
    Status {
        /// The ingress's id.
        ingress: [u8; 32],
        /// Its expiry, in nanoseconds since the Unix epoch.
        expiry: u64,
    },
    /// [`Call::Status`] of each of some ingresses, as a
    /// [`Reply::Statuses`] in their order, once heights the replica
    /// applies settle them all, or once `within` passed: a Byzantine fault
    /// tolerant shard's member tells a client what became of a write it
    /// handed to another member as soon as it knows. At most
    /// 64, as many as one signed batch carries.
    Watch {
        /// Each ingress's id, with its expiry in nanoseconds since the
        /// Unix epoch.
        ingresses: Vec<([u8; 32], u64)>,
        /// How long the client waits, at most.
        within: Duration,
    },
    /// A read or a status, as one member of a Byzantine fault tolerant
    /// shard answers it with a proof that its committee vouches for.
    Certified(Box<Self>),
    /// Where a transaction across shards stands, which only a Byzantine
    /// fault tolerant shard's member answers, with a proof: a
    /// [`Reply::Certified`] of it. The member waits until its committee
    /// vouches for a state that shows the transaction this far.
    Txn(TxnId, Progress),
    /// Has the shard take the messages apps of another Byzantine fault
    /// tolerant shard sent, on the proof that shard gives of them, which
    /// only a member answers, with a proof of what they came to: a
    /// [`Reply::Certified`], which may show some of them alone, or
    /// [`Reply::Uncertified`] when they are to be brought again.
    Deliver(BTreeSet<MessageId>, Vec<u8>),
    /// [`Call::Propose`], with the proofs from other shards that a
    /// Byzantine fault tolerant shard needs to decide a transaction
    /// across shards: each a [`Reply::Certified`]'s bytes. A crash fault
    /// tolerant shard takes the coordinator's word, and the command alone.
    Grounded(Box<Command>, Vec<Vec<u8>>),
    /// Proofs of the keys each window asks for, all of one state its
    /// committee certified, which a member of a Byzantine fault tolerant
    /// shard gives the shards that act on what it holds, as a registry's
    /// those that follow it: a [`Reply::Listed`]. At most 16 windows.
    /// The committee is to have said so at this moment or later: a member
    /// of one that rests, as no one writes to its shard, has it say so anew.
    Listed(Vec<Window>, Deadline),
    /// The first of these mails that the apps of a Byzantine fault tolerant
    /// shard sent a daemon, and await answers to: a [`Reply::Certified`] of
    /// them. The member waits a moment for one to come.
    Mails(Sought),
    /// How each epoch after the one named succeeded the one before, as a
    /// member of a Byzantine fault tolerant shard knows: a
    /// [`Reply::Successions`]. A client that believes the committee of
    /// that epoch checks each against the one before.
    Successions(u64),
    /// The split of its span and the handover of its keys that a quorum
    /// of a Byzantine fault tolerant shard's committee endorsed through
    /// its blocks, with their signatures, as a member knows: a
    /// [`Reply::Reshaped`]. The registry checks the signatures as it
    /// records either.
    Reshaped,
    /// The first [`Parcel`] of the keys in a span at a version, cut by
    /// [`Cut::DEFAULT`](oleaph_storage::Cut::DEFAULT): a
    /// [`Reply::Parcel`]. Asking again for the span
    /// that starts just after its last key gives the next, as one
    /// [`Export`](oleaph_storage::Export) would, so a span moves a parcel at a time.
    Parcel {
        /// The version to read.
        at: Version,
        /// The keys to carry.
        span: Span,
    },
    /// The passages this node's replica indexed that best match a
    /// [`Search`]: a [`Reply::Found`]. Any replica answers from its own
    /// index, outside the shard's history; one that keeps none answers
    /// [`Reply::NoReplica`].
    Search(Search),
    /// How well texts that this node read beside its replica go with some
    /// words, as of a moment: a [`Reply::Worded`], or, as [`Call::AsOf`] is
    /// answered, why the shard cannot tell of that. Its leader answers, or each
    /// member of its committee; a node that reads no texts answers
    /// [`Reply::NoReplica`].
    Words(Wording),
    /// Where this node routes a question asked in words, among the
    /// procedures the apps of the shard's space say they have: a
    /// [`Reply::Routed`]. Any replica answers, outside the shard's
    /// history; a node that routes nothing answers
    /// [`Routed::Abstained`].
    Route(String),
    /// The procedures of the shard's space's apps that only read, as
    /// their cards say them: a [`Reply::Procedures`]. Any replica
    /// answers, outside the shard's history; a node that routes nothing
    /// answers none.
    Procedures,
    /// A call of an app that only reads: [`Reply::Applied`] with the
    /// outcome a command's would be, or a refusal of the version.
    Query(Box<Query>),
    /// Which version of an app the shard installed, and how it meets the web: a
    /// [`Reply::Face`].
    Face(Shown),
    /// Which versions of an app the shard keeps, and which of its data is in a
    /// format of before there: a [`Reply::Editions`].
    Editions(AppName),
    /// How far the last version of an app is that some people got first: a
    /// [`Reply::Rollout`]. A member of a Byzantine fault tolerant shard
    /// answers, by its state; of another space, the meta shard keeps it.
    Rollout(AppName),
    /// What a node asks that keeps answers up to date, of the leader of a
    /// crash fault tolerant shard: a [`Reply::Told`], or for a read that finds
    /// nothing out what it alone is answered.
    Live(Box<Live>),
    /// What the shard changed in some time, which any of its replicas tells as
    /// far as it kept it: a [`Reply::History`].
    History(Since),
    /// How ready the node is to run the app's body of a digest, which a
    /// controller asks each member of a Byzantine fault tolerant shard
    /// before it switches the app to it: a [`Reply::Readiness`]. Any
    /// replica answers, outside the shard's history.
    Readiness(Digest),
    /// What the shard holds of the parts of apps' bodies, as a controller
    /// that installs one asks: a [`Reply::Parted`]. A member of a Byzantine
    /// fault tolerant shard answers, by its state: the shard itself says when
    /// a part is missing.
    Parting(Parting),
    /// What the jobs that put versions of apps need of a Byzantine fault
    /// tolerant shard: a [`Reply::Noted`]. Its members answer.
    Publish(Publishing),
    /// A [`Call::Face`], a [`Call::Editions`] or a [`Call::Parting`] of the apps
    /// of this area of the shard, not of the shard's own: those of one of the
    /// spaces that share it.
    Within(Prefix, Box<Self>),
    /// Runs a query that changes the shard's space, once, inside the
    /// node of the shard's leader, near what it reads: a [`Reply::Ran`].
    /// The query, as `oleaph-query` writes it, is run outside the shard's
    /// history, which takes no more than the transaction it comes to. A
    /// node that runs none answers [`Reply::Failed`].
    Run(Vec<u8>),
    /// Runs a call of an app ahead, writing nothing: a
    /// [`Reply::Rehearsed`], or a refusal of the version.
    Rehearse(Box<Rehearse>),
    /// What to do about a chunk of the shard's space that the node is to
    /// keep beside its replica of the shard. A node that keeps no chunks, or
    /// holds no replica of the shard, answers [`Reply::NoReplica`].
    Share(Sharing),
    /// The digests of the parcels a shard holds of a span now, in key
    /// order, cut by [`Cut::DEFAULT`](oleaph_storage::Cut::DEFAULT) as [`Call::Parcel`] cuts them: a
    /// [`Reply::Digests`]. A client that imports the span again need not
    /// stage what the shard holds already.
    Digests(Span),
    /// The write `id` on the fast path, to the leader of a crash fault
    /// tolerant shard: a [`Reply::Appended`] once it holds it durably, if
    /// `wait` lets it, or a [`Reply::Applied`] once it applied it.
    Accept {
        /// Which write.
        id: FastId,
        /// The writes of its gateway given up on before it, at most 1024.
        given_up: GivenUp,
        /// What it writes.
        batch: WriteBatch,
        /// How long the leader waits.
        wait: Wait,
    },
    /// The write `id` on the fast path, to a voter of a crash fault
    /// tolerant shard that does not lead: a [`Reply::Witnessed`].
    Witness {
        /// Which write.
        id: FastId,
        /// What it writes.
        batch: WriteBatch,
    },
}

/// How a node answers a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reply {
    /// The answer to [`Request::Map`].
    Map {
        /// The shards and their replicas.
        registry: Box<Registry>,
        /// How to reach each node.
        peers: BTreeMap<NodeId, Peer>,
    },
    /// The answer to [`Call::Begin`].
    Begun {
        /// The shard.
        shard: Shard,
        /// The newest version it applied.
        at: Version,
    },
    /// The answer to [`Call::Get`].
    Value(Option<Vec<u8>>),
    /// The answer to [`Call::Latest`] and [`Call::Stored`]: the version read,
    /// and the values.
    Values(Version, Vec<Option<Vec<u8>>>),
    /// The answer to [`Call::Scan`].
    Entries(Vec<KeyValue>),
    /// What a [`Ranking`] found.
    Ranked(Ranked),
    /// What an [`Indexing`] found.
    Indexed(Indexed),
    /// What a [`Slicing`] found.
    Slice(Slice),
    /// What a [`GraphRead`] found.
    Graph(Finding),
    /// The answer to [`Call::AsOf`]: what each read found, in
    /// their order.
    AsOf(Vec<Sight>),
    /// The replica cannot read as of the moment asked for: not yet, or
    /// not any more. A transaction in the way is a [`Reply::Refused`]
    /// for [`Abort::Held`] instead.
    Unsettled(Unsettled),
    /// What a read of the newest values found on a crash fault tolerant
    /// shard, with the locks of the transactions prepared there that change
    /// it: it is what the shard holds unless one of them committed before
    /// it was read, which their primaries tell.
    Beside(Box<Self>, Vec<Lock>),
    /// The answer to [`Call::Fate`].
    Fate(Fate),
    /// The answer to [`Call::Locked`]: each key, with the lock on it.
    Locked(Vec<(Vec<u8>, Lock)>),
    /// The answer to [`Call::Moving`].
    Moved(Box<Moved>),
    /// What [`Call::Propose`] did, an abort among them.
    Applied(Outcome),
    /// This replica does not lead; this one may.
    NotLeader(Option<NodeId>),
    /// The command may or may not apply: a new leader, this one if known,
    /// dropped it from this replica's log. Proposing it again may apply it
    /// twice.
    Discarded(Option<NodeId>),
    /// The shard does not hold what the call touches: it split. This is
    /// the shard now.
    Misrouted(Shard),
    /// The read cannot be served at its version.
    Refused(Abort),
    /// This node holds no replica of the shard.
    NoReplica,
    /// The command is longer than one entry of the shard's log may be: it
    /// never applies.
    TooLarge,
    /// Something else went wrong.
    Failed(String),
    /// The answer to [`Call::Submit`] and [`Call::Status`].
    Status(Status),
    /// The answer to [`Call::Submit`] of a batch of ingresses: what became
    /// of each, in order.
    Statuses(Vec<Status>),
    /// The answer to [`Call::Search`]: the shard as the replica knows it,
    /// where the next shard's keys start, and the hits, best first.
    Found(Shard, Vec<Hit>),
    /// The answer to [`Call::Words`]: how well the vertices go with the topic;
    /// `None` while the node still reads the texts of the shard. What goes by
    /// words or by a vector is a function of what the shard held at the moment,
    /// so that the members of a committee tell the same.
    Worded(Option<Fits>),
    /// The answer to [`Request::Judge`]: the passages as the judge placed
    /// them, best first.
    Judged(Vec<Placed>),
    /// The answer to [`Call::Route`].
    Routed(Routed),
    /// The answer to [`Call::Procedures`].
    Procedures(Vec<Procedure>),
    /// The answer to [`Call::Face`]: the digest of the app's body, too.
    Face(Digest, Faced),
    /// The answer to [`Call::Editions`].
    Editions(Box<Editions>, Left),
    /// The answer to [`Call::Rollout`]: `None` when the app had none.
    Rollout(Option<Box<Rollout>>),
    /// The answer to [`Call::Live`].
    Told(Box<Told>),
    /// The answer to [`Call::History`].
    History(Box<History>),
    /// The answer to [`Call::Readiness`]: `None` when the node was not told
    /// to make the body ready.
    Readiness(Option<Readiness>),
    /// The answer to [`Call::Parting`].
    Parted(Parted),
    /// The answer to [`Call::Publish`].
    Noted(Noted),
    /// The call of an app that was proposed did nothing yet, and is to be made
    /// again.
    Stopped(Stopped),
    /// The answer to [`Call::Hold`].
    Grasped(Grasp),
    /// The answer to [`Call::Run`]: what became of the query, as
    /// `oleaph-query` writes it.
    Ran(Vec<u8>),
    /// The answer to [`Call::Rehearse`].
    Rehearsed(Box<Rehearsed>),
    /// The node holds what [`Sharing::Hold`] or [`Sharing::Affirm`] asked
    /// it for, of the chunk so named.
    Held(ChunkName),
    /// What the node has of what a [`Sharing`] asked it for: nothing, when
    /// it has none of it.
    Shares(Vec<Share>),
    /// What shows that the node has the part it was to show it has:
    /// [`Sharing::Prove`].
    Proof(Proof),
    /// The answer to [`Call::Certified`]: a proof, and its certificate.
    Certified(Vec<u8>),
    /// The member cannot prove its state yet: not enough members attested
    /// it.
    Uncertified,
    /// The answer to [`Call::Listed`]: the proofs, as a listing's bytes.
    Listed(Vec<u8>),
    /// The answer to [`Call::Successions`]: their count, `u32`, each
    /// succession's bytes, then, unless there are more, the member's
    /// signed word that it sits in the epoch they lead to, if it does.
    Successions(Vec<u8>),
    /// The answer to [`Call::Reshaped`]: how many there are, `u32`, then
    /// each split or handover and the signatures.
    Reshaped(Vec<u8>),
    /// The answer to [`Call::Parcel`]: the first parcel, or none when the
    /// span holds no key at the version.
    Parcel(Option<Parcel>),
    /// The answer to [`Call::Digests`]: their count, `u32`, then each
    /// digest's 32 bytes; at most 1024, the first.
    Digests(Vec<ParcelDigest>),
    /// The answer to [`Call::Accept`] while the write is not applied yet:
    /// the leader holds it durably at `index` of its log, in `term`, and
    /// `needed` of these `witnesses`, at most 256, must record it.
    Appended {
        /// The leader's term.
        term: u64,
        /// Where it went.
        index: u64,
        /// The other voters whose records count, each in its incarnation.
        witnesses: BTreeMap<NodeId, u64>,
        /// How many of their records make it done: every one's at most, and
        /// none where the leader votes alone.
        needed: usize,
    },
    /// The answer to [`Call::Witness`].
    Witnessed(Witnessed),
}

impl Request {
    /// Whether it is not to be made again when it is not known whether it
    /// was carried out.
    pub(crate) const fn is_once(&self) -> bool {
        matches!(self, Self::Shard(_, call) if !call.is_repeatable())
    }

    /// Encodes the request.
    ///
    /// # Errors
    ///
    /// When a key or a command is too long to encode, or a command writes
    /// nothing.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Map => out.push(MAP),
            Self::Shard(shard, call) => {
                out.push(SHARD);
                out.extend_from_slice(&shard.get().to_le_bytes());
                call.encode(&mut out)?;
            }
            Self::Judge(judging) => {
                out.push(JUDGE);
                judging.encode(&mut out)?;
            }
            Self::Share(space, sharing) => {
                out.push(SHARE);
                out.extend_from_slice(&space.get().to_le_bytes());
                sharing.encode(&mut out)?;
            }
        }
        Ok(out)
    }

    /// Decodes what [`Request::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole request.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let request = match reader.read::<u8>()? {
            MAP => Self::Map,
            SHARD => Self::Shard(ShardId::new(reader.read()?), Call::decode(&mut reader)?),
            JUDGE => Self::Judge(Judging::decode(&mut reader)?),
            SHARE => Self::Share(SpaceId::new(reader.read()?), Sharing::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(request)
    }
}

/// How far a transaction across shards is to have come on a shard: see
/// [`Call::Txn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// Its part is prepared there, or decided already.
    Prepared,
    /// It is decided there.
    Decided,
    /// It came as far as it did, if it began there at all: the proof is of
    /// where the shard stands.
    Any,
}

impl Progress {
    /// Whether a transaction at `stage`, or none, came this far.
    #[must_use]
    pub const fn is_reached_at(self, stage: Option<Stage>) -> bool {
        match self {
            Self::Prepared => stage.is_some(),
            Self::Decided => matches!(stage, Some(Stage::Decided { .. })),
            Self::Any => true,
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Prepared => 1,
            Self::Decided => 2,
            Self::Any => 3,
        }
    }

    const fn of(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            1 => Ok(Self::Prepared),
            2 => Ok(Self::Decided),
            3 => Ok(Self::Any),
            _ => Err(DecodeError::Invalid),
        }
    }
}

impl Call {
    /// Whether the node asked runs an app to answer it, which takes it far
    /// longer than to look something up: milliseconds, for one in JS.
    #[must_use]
    pub const fn runs_an_app(&self) -> bool {
        if let Self::Live(asked) = self {
            asked.runs_an_app()
        } else {
            matches!(self, Self::Query(_) | Self::Rehearse(_))
        }
    }

    /// The keys it reads, from the first to the last, if it reads keys of
    /// the shard as its leader: where it falls among them. A span with no
    /// end reaches from its start only.
    #[must_use]
    pub fn reads(&self) -> Option<oleaph_storage::Reach<'_>> {
        match self {
            Self::Get { key, .. } | Self::Stored(key) => {
                oleaph_storage::Reach::of([key.as_slice()])
            }
            Self::Latest(keys, _) | Self::Await { keys, .. } => {
                oleaph_storage::Reach::of(keys.iter().map(Vec::as_slice))
            }
            Self::LatestRange(window) | Self::Scan { window, .. } => spanned(window.span()),
            Self::LatestSlice(span, _) => spanned(span),
            Self::LatestRanking(ranking) => oleaph_storage::Reach::of([ranking.key()]),
            Self::LatestIndexing(indexing) => oleaph_storage::Reach::of([indexing.key()]),
            // A graph's partitions are not keys.
            Self::LatestGraph(_)
            | Self::AsOf(_)
            | Self::Moving(_)
            | Self::History(_)
            | Self::Fate(_)
            | Self::Locked(_)
            | Self::Begin
            | Self::Propose(_)
            | Self::Hold(_)
            | Self::Submit(_)
            | Self::Status { .. }
            | Self::Watch { .. }
            | Self::Certified(_)
            | Self::Txn(..)
            | Self::Deliver(..)
            | Self::Grounded(..)
            | Self::Listed(..)
            | Self::Mails(_)
            | Self::Successions(_)
            | Self::Reshaped { .. }
            | Self::Parcel { .. }
            | Self::Digests { .. }
            | Self::Search(_)
            | Self::Words(_)
            | Self::Route(_)
            | Self::Procedures
            | Self::Query(_)
            | Self::Face(_)
            | Self::Editions(_)
            | Self::Rollout(_)
            | Self::Live(_)
            | Self::Readiness(_)
            | Self::Parting(_)
            | Self::Publish(_)
            | Self::Within(..)
            | Self::Run(_)
            | Self::Rehearse(_)
            | Self::Share(_)
            | Self::Accept { .. }
            | Self::Witness { .. } => None,
        }
    }

    /// Whether asking again, when it is not known whether the first was
    /// answered, does nothing more than asking once: see
    /// [`Command::is_repeatable`]. A committee knows an order it is given
    /// again, and the fast path a write; a query that ran would say again
    /// what it did not do.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        if let Some(command) = self.proposes() {
            command.is_repeatable()
        } else {
            !matches!(self, Self::Run(_))
        }
    }

    /// What it has the shard's log take, if it is to take a command as it is.
    pub(crate) const fn proposes(&self) -> Option<&Command> {
        match self {
            Self::Propose(command) => Some(command),
            Self::Hold(asked) => asked.writes(),
            _ => None,
        }
    }

    /// How long the call may take where it runs.
    pub(crate) fn takes(&self) -> Takes {
        if matches!(self, Self::Query(_) | Self::Live(_))
            || self.proposes().is_some_and(answering::calling::is_long)
        {
            Takes::Long
        } else {
            Takes::Moments
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Begin => out.push(BEGIN),
            Self::Get { at, key } => {
                out.push(GET);
                out.extend_from_slice(&at.get().to_le_bytes());
                put_bytes(out, key)?;
            }
            Self::Latest(keys, quota) => {
                put_keys(out, LATEST, keys)?;
                out.extend_from_slice(&quota.bytes().to_le_bytes());
            }
            Self::Stored(key) => put_tagged(out, STORED, key)?,
            Self::Await { keys, within } => {
                put_keys(out, AWAIT, keys)?;
                out.extend_from_slice(&millis(*within).to_le_bytes());
            }
            Self::LatestRange(window) => put_window(out, window)?,
            Self::LatestRanking(ranking) => put_body(out, LATEST_RANKING, ranking)?,
            Self::LatestSlice(span, slicing) => {
                put_span(out, LATEST_SLICE, span)?;
                slicing.encode(out)?;
            }
            Self::LatestIndexing(indexing) => put_body(out, LATEST_INDEXING, indexing)?,
            Self::LatestGraph(read) => put_read(out, read),
            Self::AsOf(asked) => asked.encode(out)?,
            Self::Moving(asked) => asked.encode(out)?,
            Self::Fate(lock) => locked::put_lock(out, lock)?,
            Self::Locked(spans) => locked::put_spans(out, spans)?,
            Self::Search(search) => search.encode(out)?,
            Self::Words(wording) => put_body(out, WORDS, wording)?,
            Self::Route(question) => put_tagged(out, ROUTE, question.as_bytes())?,
            Self::Procedures => out.push(CARDS),
            Self::Query(query) => query.encode(out)?,
            Self::Rehearse(asked) => asked.encode(out)?,
            Self::Editions(app) => put_tagged(out, EDITIONS, app.as_str().as_bytes())?,
            Self::Live(asked) => asked.encode(out)?,
            Self::History(asked) => asked.encode(out),
            Self::Rollout(app) => put_tagged(out, ROLLOUT, app.as_str().as_bytes())?,
            Self::Face(app) => put_tagged(out, FACE, app.to_string().as_bytes())?,
            Self::Readiness(digest) => query::put_asked(out, *digest),
            Self::Parting(asked) => asked.encode(out)?,
            Self::Publish(asked) => asked.encode(out)?,
            Self::Within(area, asked) => put_within(out, area, asked)?,
            Self::Run(asked) => put_tagged(out, RUN, asked)?,
            Self::Share(sharing) => {
                out.push(SHARED);
                sharing.encode(out)?;
            }
            Self::Scan { at, window } => {
                out.push(SCAN);
                out.extend_from_slice(&at.get().to_le_bytes());
                window.encode(out)?;
            }
            Self::Propose(command) => {
                let encoded = command.clone().encode().map_err(io::Error::other)?;
                put_tagged(out, PROPOSE, encoded.payload())?;
                put_sender(out, asked_from(command));
            }
            Self::Hold(asked) => asked.encode(out)?,
            Self::Submit(order) => put_tagged(out, SUBMIT, order)?,
            Self::Status { ingress, expiry } => put_ingress(out, STATUS, ingress, *expiry),
            Self::Watch { ingresses, within } => put_watch(out, ingresses, *within)?,
            Self::Certified(call) => {
                out.push(CERTIFY);
                call.encode(out)?;
            }
            Self::Txn(id, progress) => {
                out.push(TXN);
                out.extend_from_slice(&id.get().to_le_bytes());
                out.push(progress.tag());
            }
            Self::Deliver(ids, proof) => shown::put_delivered(out, ids, proof)?,
            Self::Grounded(command, proofs) => shown::put_grounded(out, command, proofs)?,
            Self::Listed(windows, since) => put_listed(out, windows, *since)?,
            Self::Mails(sought) => sought.put(out)?,
            Self::Successions(epoch) => {
                out.push(SUCCEED);
                out.extend_from_slice(&epoch.to_le_bytes());
            }
            Self::Reshaped => out.push(RESHAPE),
            Self::Parcel { at, span } => put_span_at(out, PARCEL, *at, span)?,
            Self::Digests(span) => put_span(out, DIGESTS, span)?,
            Self::Accept {
                id,
                given_up,
                batch,
                wait,
            } => put_accept(out, (*id, batch), given_up, *wait)?,
            Self::Witness { id, batch } => put_fast(out, WITNESS, *id, batch)?,
        }
        Ok(())
    }

    /// Whether a member can prove its answer to the call.
    #[must_use]
    pub const fn is_provable(&self) -> bool {
        match self {
            Self::Begin
            | Self::Get { .. }
            | Self::Scan { .. }
            | Self::Stored(_)
            | Self::Status { .. }
            | Self::Txn(..)
            | Self::Deliver(..) => true,
            // One proof shows one key's newest value, not several.
            Self::Latest(keys, _) => keys.len() == 1,
            Self::LatestRange(_)
            | Self::LatestRanking(_)
            | Self::LatestIndexing(_)
            | Self::LatestSlice(..)
            | Self::LatestGraph(_)
            | Self::AsOf(_)
            | Self::Moving(_)
            | Self::History(_)
            | Self::Fate(_)
            | Self::Locked(_)
            | Self::Await { .. }
            | Self::Propose(_)
            | Self::Hold(_)
            | Self::Submit(_)
            | Self::Watch { .. }
            | Self::Certified(_)
            | Self::Grounded(..)
            | Self::Listed(..)
            | Self::Mails(_)
            | Self::Successions(_)
            | Self::Reshaped
            | Self::Parcel { .. }
            | Self::Search(_)
            | Self::Words(_)
            | Self::Route(_)
            | Self::Procedures
            | Self::Query(_)
            | Self::Face(_)
            | Self::Editions(_)
            | Self::Rollout(_)
            | Self::Live(_)
            | Self::Readiness(_)
            | Self::Parting(_)
            | Self::Publish(_)
            | Self::Within(..)
            | Self::Run(_)
            | Self::Rehearse(_)
            | Self::Share(_)
            | Self::Digests(_)
            | Self::Accept { .. }
            | Self::Witness { .. } => false,
        }
    }

    /// Reads a call. One that holds another holds one that holds none: whoever
    /// sends it has no say in how deep it goes.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            // What is certified is a read or a status.
            CERTIFY => {
                let call = Self::decode_plain(reader.read()?, reader)?;
                if call.is_provable() {
                    Ok(Self::Certified(Box::new(call)))
                } else {
                    Err(DecodeError::Invalid)
                }
            }
            // What is asked is of an area's apps.
            WITHIN => {
                let area = Prefix::new(reader.bytes()?);
                let asked = Self::decode_plain(reader.read()?, reader)?;
                if matches!(
                    asked,
                    Self::Face(_)
                        | Self::Editions(_)
                        | Self::Rollout(_)
                        | Self::Parting(_)
                        | Self::Publish(_)
                ) {
                    Ok(Self::Within(area, Box::new(asked)))
                } else {
                    Err(DecodeError::Invalid)
                }
            }
            tag => Self::decode_plain(tag, reader),
        }
    }

    /// Reads the rest of the call tagged `tag`, which holds no other.
    fn decode_plain(tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match tag {
            BEGIN => Ok(Self::Begin),
            GET => Ok(Self::Get {
                at: Version::new(reader.read()?),
                key: reader.bytes()?.to_vec(),
            }),
            LATEST => Ok(Self::Latest(read_keys(reader)?, Quota::of(reader.read()?))),
            STORED => Ok(Self::Stored(reader.bytes()?.to_vec())),
            AWAIT => Ok(Self::Await {
                keys: read_keys(reader)?,
                within: Duration::from_millis(reader.read()?),
            }),
            LATEST_RANGE => Ok(Self::LatestRange(Window::decode(reader)?)),
            LATEST_RANKING => Ok(Self::LatestRanking(Ranking::decode(reader)?)),
            LATEST_SLICE => read_latest_slice(reader),
            LATEST_INDEXING => Ok(Self::LatestIndexing(Indexing::decode(reader)?)),
            LATEST_GRAPH => Ok(Self::LatestGraph(GraphRead::decode(reader)?)),
            AS_OF => Ok(Self::AsOf(AsOf::decode(reader)?)),
            MOVING => Ok(Self::Moving(Moving::decode(reader)?)),
            FATE => Ok(Self::Fate(Lock::decode(reader)?)),
            LOCKED => Ok(Self::Locked(locked::read_spans(reader)?)),
            SEARCH => Ok(Self::Search(Search::decode(reader)?)),
            WORDS => Ok(Self::Words(Wording::decode(reader)?)),
            ROUTE => Ok(Self::Route(procedure::read_route(reader)?)),
            CARDS => Ok(Self::Procedures),
            QUERY => Ok(Self::Query(Box::new(Query::decode(reader)?))),
            REHEARSE => Ok(Self::Rehearse(Box::new(Rehearse::decode(reader)?))),
            EDITIONS => procedure::spelled(reader).map(Self::Editions),
            HISTORY => Ok(Self::History(Since::decode(reader)?)),
            LIVE => Ok(Self::Live(Box::new(Live::decode(reader)?))),
            ROLLOUT => procedure::spelled(reader).map(Self::Rollout),
            FACE => query::read_shown(reader).map(Self::Face),
            READINESS => Ok(Self::Readiness(Digest::decode(reader)?)),
            PARTING => Parting::decode(reader).map(Self::Parting),
            PUBLISH => Publishing::decode(reader).map(Self::Publish),
            RUN => Ok(Self::Run(reader.bytes()?.to_vec())),
            SHARED => Ok(Self::Share(Sharing::decode(reader)?)),
            SCAN => Ok(Self::Scan {
                at: Version::new(reader.read()?),
                window: Window::decode(reader)?,
            }),
            PROPOSE => {
                let command = Command::decode(reader.bytes()?)?;
                let from = read_sender(reader)?;
                Ok(Self::Propose(sent(command, from)))
            }
            HOLD => Ok(Self::Hold(Box::new(Holding::decode(reader)?))),
            SUBMIT => Ok(Self::Submit(reader.bytes()?.to_vec())),
            STATUS => Ok(Self::Status {
                ingress: reader.read()?,
                expiry: reader.read()?,
            }),
            WATCH => read_watch(reader),
            TXN => read_txn(reader),
            DELIVER => shown::read_delivered(reader).map(|(ids, proof)| Self::Deliver(ids, proof)),
            GROUNDED => shown::read_grounded(reader)
                .map(|(command, proofs)| Self::Grounded(Box::new(command), proofs)),
            LIST => read_listed(reader),
            MAILS => Sought::read(reader).map(Self::Mails),
            SUCCEED => Ok(Self::Successions(reader.read()?)),
            PARCEL => Ok(Self::Parcel {
                at: Version::new(reader.read()?),
                span: Span::decode(reader)?,
            }),
            RESHAPE => Ok(Self::Reshaped),
            DIGESTS => Ok(Self::Digests(Span::decode(reader)?)),
            ACCEPT => {
                let (id, batch) = read_fast(reader)?;
                let wait = match reader.read::<u8>()? {
                    APPENDED_FIRST => Wait::Appended,
                    APPLIED_FIRST => Wait::Applied,
                    other => return Err(DecodeError::Tag(other)),
                };
                let count = reader.read::<u32>()?;
                if u64::from(count) > MOST_GIVEN_UP {
                    return Err(DecodeError::Invalid);
                }
                let mut given_up = Vec::new();
                for _ in 0..count {
                    given_up.push(reader.read()?);
                }
                Ok(Self::Accept {
                    id,
                    given_up: given_up.into_iter().collect::<GivenUp>(),
                    batch,
                    wait,
                })
            }
            WITNESS => {
                let (id, batch) = read_fast(reader)?;
                Ok(Self::Witness { id, batch })
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Reply {
    /// Where to ask instead, when this reply is not the answer: `Some`
    /// with the leader the node named, if it named one, when the node
    /// does not lead, dropped the command for a new leader, or holds no
    /// replica of the shard; `None` when this is the answer.
    #[must_use]
    pub const fn redirect(&self) -> Option<Option<NodeId>> {
        match self {
            Self::NotLeader(leader) | Self::Discarded(leader) => Some(*leader),
            Self::NoReplica => Some(None),
            Self::Map { .. }
            | Self::Begun { .. }
            | Self::Value(_)
            | Self::Values(..)
            | Self::Entries(_)
            | Self::Ranked(_)
            | Self::Indexed(_)
            | Self::Slice(_)
            | Self::Graph(_)
            | Self::AsOf(_)
            | Self::Moved(_)
            | Self::History(_)
            | Self::Beside(..)
            | Self::Fate(_)
            | Self::Locked(_)
            | Self::Unsettled(_)
            | Self::Parcel(_)
            | Self::Digests(_)
            | Self::Applied(_)
            | Self::Misrouted(_)
            | Self::Refused(_)
            | Self::TooLarge
            | Self::Failed(_)
            | Self::Status(_)
            | Self::Statuses(_)
            | Self::Found(..)
            | Self::Worded(_)
            | Self::Judged(_)
            | Self::Routed(_)
            | Self::Procedures(_)
            | Self::Face(..)
            | Self::Editions(..)
            | Self::Rollout(_)
            | Self::Told(_)
            | Self::Readiness(_)
            | Self::Parted(_)
            | Self::Noted(_)
            | Self::Stopped(_)
            | Self::Grasped(_)
            | Self::Ran(_)
            | Self::Rehearsed(_)
            | Self::Held(_)
            | Self::Shares(_)
            | Self::Proof(_)
            | Self::Certified(_)
            | Self::Uncertified
            | Self::Listed(_)
            | Self::Successions(_)
            | Self::Reshaped(_)
            | Self::Appended { .. }
            | Self::Witnessed(_) => None,
        }
    }

    /// What it found, whatever else is prepared beside it: the reply
    /// itself, unless it is a [`Reply::Beside`].
    #[must_use]
    pub fn found(&self) -> &Self {
        if let Self::Beside(found, _) = self {
            found
        } else {
            self
        }
    }

    /// [`Reply::found`]: what a Byzantine fault tolerant shard's member
    /// answers, whose reads may be a little behind for all but the client
    /// that wrote.
    #[cfg(feature = "bft")]
    pub(crate) fn into_found(self) -> Self {
        if let Self::Beside(found, _) = self {
            *found
        } else {
            self
        }
    }

    /// Encodes the reply.
    ///
    /// # Errors
    ///
    /// When a key or a value is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Map { registry, peers } => put_map(&mut out, registry, peers)?,
            Self::Begun { shard, at } => {
                out.push(BEGUN);
                shard.encode(&mut out)?;
                out.extend_from_slice(&at.get().to_le_bytes());
            }
            Self::Value(value) => {
                out.push(VALUE);
                put_value(&mut out, value.as_deref())?;
            }
            Self::Values(at, values) => put_values(&mut out, *at, values)?,
            Self::Entries(entries) => put_entries(&mut out, entries)?,
            Self::Applied(outcome) => {
                out.push(APPLIED);
                outcome.encode(&mut out).map_err(io::Error::other)?;
            }
            Self::Ranked(ranked) => put_body(&mut out, RANKED, ranked)?,
            Self::Indexed(indexed) => put_body(&mut out, INDEXED, indexed)?,
            Self::Slice(slice) => put_body(&mut out, SLICE, slice)?,
            Self::Graph(found) => {
                out.push(GRAPH);
                oleaph_graph::found::encode(found, &mut out).map_err(io::Error::other)?;
            }
            Self::AsOf(found) => as_of::put_found(&mut out, found)?,
            Self::Moved(moved) => moved.encode(&mut out)?,
            Self::Beside(found, locks) => locked::put_beside(&mut out, &found.encode()?, locks)?,
            Self::Fate(fate) => put_fate(&mut out, *fate),
            Self::Locked(keys) => locked::put_locked(&mut out, keys)?,
            Self::Unsettled(unsettled) => as_of::put_unsettled(&mut out, *unsettled),
            Self::NotLeader(leader) => put_node(&mut out, NOT_LEADER, *leader),
            Self::Discarded(leader) => put_node(&mut out, DISCARDED, *leader),
            Self::Misrouted(shard) => {
                out.push(MISROUTED);
                shard.encode(&mut out)?;
            }
            Self::Refused(abort) => {
                out.push(REFUSED);
                abort.encode(&mut out).map_err(io::Error::other)?;
            }
            Self::NoReplica => out.push(NO_REPLICA),
            Self::TooLarge => out.push(TOO_LARGE),
            Self::Failed(reason) => put_tagged(&mut out, FAILED, reason.as_bytes())?,
            Self::Status(status) => {
                out.push(STATUSED);
                status.encode(&mut out)?;
            }
            Self::Statuses(statuses) => put_statuses(&mut out, statuses)?,
            Self::Found(shard, hits) => search::put_found(&mut out, shard, hits)?,
            Self::Worded(fits) => put_worded(&mut out, fits.as_ref())?,
            Self::Judged(placed) => search::put_judged(&mut out, placed)?,
            Self::Routed(routed) => routed.encode(&mut out)?,
            Self::Rehearsed(rehearsed) => rehearsed.encode(&mut out)?,
            Self::Editions(editions, left) => query::put_editions(&mut out, editions, left)?,
            Self::Told(told) => told.encode(&mut out)?,
            Self::History(history) => put_history(&mut out, history)?,
            Self::Rollout(rollout) => query::put_rollout(&mut out, rollout.as_deref()),
            Self::Face(digest, face) => query::put_face(&mut out, *digest, face)?,
            Self::Readiness(readiness) => query::put_readiness(&mut out, *readiness),
            Self::Parted(told) => told.encode(&mut out)?,
            Self::Noted(told) => told.encode(&mut out)?,
            Self::Stopped(stopped) => {
                out.push(STOPPED);
                stopped.encode(&mut out)?;
            }
            Self::Grasped(grasp) => {
                out.push(GRASPED);
                grasp.encode(&mut out)?;
            }
            Self::Ran(report) => put_tagged(&mut out, RAN, report)?,
            Self::Procedures(procedures) => procedure::put_procedures(&mut out, procedures)?,
            Self::Held(name) => chunk::put_name(&mut out, HELD, *name),
            Self::Proof(proof) => {
                out.push(PROOF);
                proof.encode(&mut out)?;
            }
            Self::Shares(shares) => {
                out.push(SHARES);
                put_shares(&mut out, shares)?;
            }
            Self::Certified(certified) => put_tagged(&mut out, CERTIFIED, certified)?,
            Self::Uncertified => out.push(UNCERTIFIED),
            Self::Listed(listed) => put_tagged(&mut out, LISTED, listed)?,
            Self::Successions(successions) => put_tagged(&mut out, SUCCEEDED, successions)?,
            Self::Reshaped(reshaped) => put_tagged(&mut out, RESHAPED, reshaped)?,
            Self::Parcel(parcel) => moving::put_parcel(&mut out, parcel.as_ref())?,
            Self::Digests(digests) => moving::put_digests(&mut out, digests)?,
            Self::Appended {
                term,
                index,
                witnesses,
                needed,
            } => put_appended(&mut out, (*term, *index), witnesses, *needed)?,
            Self::Witnessed(witnessed) => put_witnessed(&mut out, *witnessed),
        }
        Ok(out)
    }

    /// Decodes what [`Reply::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole reply.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let reply = match reader.read::<u8>()? {
            MAPPED => Self::Map {
                registry: Box::new(Registry::decode(&mut reader)?),
                peers: read_peers(&mut reader)?,
            },
            BEGUN => Self::Begun {
                shard: Shard::decode(&mut reader)?,
                at: Version::new(reader.read()?),
            },
            VALUE => Self::Value(read_value(&mut reader)?),
            VALUES => {
                let at = Version::new(reader.read()?);
                let mut values = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    values.push(read_value(&mut reader)?);
                }
                Self::Values(at, values)
            }
            ENTRIES => Self::Entries(read_pairs(&mut reader)?),
            APPLIED => Self::Applied(Outcome::decode(&mut reader)?),
            RANKED => Self::Ranked(Ranked::decode(&mut reader)?),
            SLICE => Self::Slice(Slice::decode(&mut reader)?),
            INDEXED => Self::Indexed(Indexed::decode(&mut reader)?),
            GRAPH => Self::Graph(oleaph_graph::found::decode(&mut reader)?),
            THEN => Self::AsOf(as_of::read_sights(&mut reader)?),
            MOVED => Self::Moved(Box::new(Moved::decode(&mut reader)?)),
            BESIDE => {
                let (found, locks) = locked::read_beside(&mut reader)?;
                Self::Beside(Box::new(Self::decode(found)?), locks)
            }
            FATED => Self::Fate(Fate::decode(&mut reader)?),
            LOCKS => Self::Locked(locked::read_locked(&mut reader)?),
            UNSETTLED => Self::Unsettled(as_of::read_unsettled(&mut reader)?),
            NOT_LEADER => Self::NotLeader(read_node(&mut reader)?),
            DISCARDED => Self::Discarded(read_node(&mut reader)?),
            MISROUTED => Self::Misrouted(Shard::decode(&mut reader)?),
            REFUSED => Self::Refused(Abort::decode(&mut reader)?),
            NO_REPLICA => Self::NoReplica,
            TOO_LARGE => Self::TooLarge,
            FAILED => Self::Failed(
                String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)?,
            ),
            STATUSED => Self::Status(Status::decode(&mut reader)?),
            STATUSES => {
                let mut statuses = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    statuses.push(Status::decode(&mut reader)?);
                }
                Self::Statuses(statuses)
            }
            FOUND => {
                let (shard, hits) = search::read_found(&mut reader)?;
                Self::Found(shard, hits)
            }
            WORDED => Self::Worded(places::read_fits(&mut reader)?),
            JUDGED => Self::Judged(search::read_judged(&mut reader)?),
            ROUTED => Self::Routed(Routed::decode(&mut reader)?),
            REHEARSED => Self::Rehearsed(Box::new(Rehearsed::decode(&mut reader)?)),
            KEPT => Self::Editions(
                Box::new(Editions::decode(&mut reader)?),
                Left::decode(&mut reader)?,
            ),
            TRACED => Self::History(Box::new(read_history(&mut reader)?)),
            TOLD => Self::Told(Box::new(Told::decode(&mut reader)?)),
            ROLLED => Self::Rollout(query::read_rollout(&mut reader)?),
            FACED => {
                let (digest, face) = query::read_face(&mut reader)?;
                Self::Face(digest, face)
            }
            READIED => Self::Readiness(query::read_readiness(&mut reader)?),
            PARTED => Self::Parted(Parted::decode(&mut reader)?),
            NOTED => Self::Noted(Noted::decode(&mut reader)?),
            STOPPED => Self::Stopped(Stopped::decode(&mut reader)?),
            GRASPED => Self::Grasped(Grasp::decode(&mut reader)?),
            RAN => Self::Ran(reader.bytes()?.to_vec()),
            PROCEDURES => Self::Procedures(procedure::read_procedures(&mut reader)?),
            HELD => Self::Held(ChunkName::decode(&mut reader)?),
            PROOF => Self::Proof(Proof::decode(&mut reader)?),
            SHARES => Self::Shares(read_shares(&mut reader)?),
            CERTIFIED => Self::Certified(reader.bytes()?.to_vec()),
            UNCERTIFIED => Self::Uncertified,
            LISTED => Self::Listed(reader.bytes()?.to_vec()),
            SUCCEEDED => Self::Successions(reader.bytes()?.to_vec()),
            RESHAPED => Self::Reshaped(reader.bytes()?.to_vec()),
            PARCELED => Self::Parcel(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Parcel::decode(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            DIGESTED => Self::Digests(moving::read_digests(&mut reader)?),
            APPENDED => read_appended(&mut reader)?,
            WITNESSED => Self::Witnessed(read_witnessed(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(reply)
    }
}

/// Writes `shares`, of which there are no more than a node has of a chunk.
fn put_shares(out: &mut Vec<u8>, shares: &[Share]) -> io::Result<()> {
    out.push(u8::try_from(shares.len()).map_err(io::Error::other)?);
    shares.iter().try_for_each(|share| share.encode(out))
}

/// Reads what [`put_shares`] wrote.
fn read_shares(reader: &mut Reader<'_>) -> Result<Vec<Share>, DecodeError> {
    let count: u8 = reader.read()?;
    (0..count).map(|_| Share::decode(reader)).collect()
}

/// Appends [`Call::Listed`] of `windows`, as of `since` or later.
fn put_listed(out: &mut Vec<u8>, windows: &[Window], since: Deadline) -> io::Result<()> {
    out.push(LIST);
    out.extend_from_slice(&since.nanos().to_le_bytes());
    put_count(out, windows.len())?;
    windows.iter().try_for_each(|window| window.encode(out))
}

/// Appends where a call was asked for `from`, which is no part of the command
/// that the call is, for [`read_sender`].
fn put_sender(out: &mut Vec<u8>, from: Option<Sender>) {
    match from {
        None => out.push(0),
        Some(from) => {
            out.push(1);
            out.extend_from_slice(&from.get().to_le_bytes());
        }
    }
}

/// Where `command` was asked for from, if it is a call and that is known.
fn asked_from(command: &Command) -> Option<Sender> {
    if let Command::Call(call) = command {
        call.sender()
    } else {
        None
    }
}

/// `command`, asked for from `from` if it is a call.
fn sent(command: Command, from: Option<Sender>) -> Command {
    if let Command::Call(call) = command {
        Command::Call(call.sent_from(from))
    } else {
        command
    }
}

/// Reads what [`put_sender`] wrote.
fn read_sender(reader: &mut Reader<'_>) -> Result<Option<Sender>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => Ok(Some(Sender::new(reader.read()?))),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Appends [`Reply::Fate`] of `fate`.
fn put_fate(out: &mut Vec<u8>, fate: Fate) {
    out.push(FATED);
    fate.encode(out);
}

/// Appends [`Reply::Worded`] of `fits`.
fn put_worded(out: &mut Vec<u8>, fits: Option<&Fits>) -> io::Result<()> {
    out.push(WORDED);
    places::put_fits(out, fits)
}

/// The call tagged `tag` that names `span` at the version `at`.
fn put_span_at(out: &mut Vec<u8>, tag: u8, at: Version, span: &Span) -> io::Result<()> {
    out.push(tag);
    out.extend_from_slice(&at.get().to_le_bytes());
    span.encode(out)
}

/// A [`Call::LatestSlice`], after its tag.
fn read_latest_slice(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let span = Span::decode(reader)?;
    Ok(Call::LatestSlice(span, Slicing::decode(reader)?))
}

/// A [`Call::Txn`], after its tag.
fn read_txn(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let id = TxnId::new(reader.read()?);
    Ok(Call::Txn(id, Progress::of(reader.read()?)?))
}

/// A [`Call::Listed`], after its tag.
fn read_listed(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let since = Deadline::from_nanos(reader.read()?);
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_WINDOWS) {
        return Err(DecodeError::Invalid);
    }
    let mut windows = Vec::new();
    for _ in 0..count {
        windows.push(Window::decode(reader)?);
    }
    Ok(Call::Listed(windows, since))
}

/// Writes a [`Call::Watch`] of `ingresses`, tagged.
fn put_watch(out: &mut Vec<u8>, ingresses: &[([u8; 32], u64)], within: Duration) -> io::Result<()> {
    out.push(WATCH);
    put_count(out, ingresses.len())?;
    for (ingress, expiry) in ingresses {
        out.extend_from_slice(ingress);
        out.extend_from_slice(&expiry.to_le_bytes());
    }
    out.extend_from_slice(&millis(within).to_le_bytes());
    Ok(())
}

/// A [`Call::Watch`], after its tag.
fn read_watch(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_WATCHED) {
        return Err(DecodeError::Invalid);
    }
    let mut ingresses = Vec::new();
    for _ in 0..count {
        ingresses.push((reader.read()?, reader.read()?));
    }
    Ok(Call::Watch {
        ingresses,
        within: Duration::from_millis(reader.read()?),
    })
}

/// The call tagged `tag` that names the ingress `ingress`, which
/// expires at `expiry`.
fn put_ingress(out: &mut Vec<u8>, tag: u8, ingress: &[u8; 32], expiry: u64) {
    out.push(tag);
    out.extend_from_slice(ingress);
    out.extend_from_slice(&expiry.to_le_bytes());
}

/// `length` in whole milliseconds, as a call carries it: the most it
/// can, if longer.
fn millis(length: Duration) -> u64 {
    u64::try_from(length.as_millis()).unwrap_or(u64::MAX)
}

/// Appends [`Reply::Statuses`] with `statuses`.
fn put_statuses(out: &mut Vec<u8>, statuses: &[Status]) -> io::Result<()> {
    out.push(STATUSES);
    put_count(out, statuses.len())?;
    statuses.iter().try_for_each(|status| status.encode(out))
}

/// Writes a [`Call::Accept`]: the write, how long the leader waits, then the
/// writes given up on as `count u32 (seq u64)*`.
fn put_accept(
    out: &mut Vec<u8>,
    (id, batch): (FastId, &WriteBatch),
    given_up: &GivenUp,
    wait: Wait,
) -> io::Result<()> {
    put_fast(out, ACCEPT, id, batch)?;
    out.push(match wait {
        Wait::Appended => APPENDED_FIRST,
        Wait::Applied | _ => APPLIED_FIRST,
    });
    let seqs: Vec<u64> = given_up.clone().into_iter().collect();
    put_count(out, seqs.len())?;
    for seq in seqs {
        out.extend_from_slice(&seq.to_le_bytes());
    }
    Ok(())
}

/// Writes `tag`, then the write `id` on the fast path: its gateway and
/// number, `u64` each, then `batch` as a command.
fn put_fast(out: &mut Vec<u8>, tag: u8, id: FastId, batch: &WriteBatch) -> io::Result<()> {
    out.push(tag);
    out.extend_from_slice(&id.gate().to_le_bytes());
    out.extend_from_slice(&id.seq().to_le_bytes());
    let encoded = Command::Kv(batch.clone())
        .encode()
        .map_err(io::Error::other)?;
    put_bytes(out, encoded.payload())
}

/// Reads what [`put_fast`] wrote after its tag.
fn read_fast(reader: &mut Reader<'_>) -> Result<(FastId, WriteBatch), DecodeError> {
    let id = FastId::new(reader.read()?, reader.read()?);
    match Command::decode(reader.bytes()?)? {
        Command::Kv(batch) => Ok((id, batch)),
        Command::Txn(_)
        | Command::Prepare(_)
        | Command::Decide(_)
        | Command::Collect(_)
        | Command::Script(_)
        | Command::Call(_)
        | Command::Install(_)
        | _ => Err(DecodeError::Invalid),
    }
}

/// Writes an answer that the leader appended a write at `index` in
/// `term`, with whose records of it count: a tag, `term u64 index u64
/// count u32 (voter u64 incarnation u64)* needed u32`.
fn put_appended(
    out: &mut Vec<u8>,
    (term, index): (u64, u64),
    witnesses: &BTreeMap<NodeId, u64>,
    needed: usize,
) -> io::Result<()> {
    out.push(APPENDED);
    out.extend_from_slice(&term.to_le_bytes());
    out.extend_from_slice(&index.to_le_bytes());
    put_count(out, witnesses.len())?;
    for (voter, incarnation) in witnesses {
        out.extend_from_slice(&voter.get().to_le_bytes());
        out.extend_from_slice(&incarnation.to_le_bytes());
    }
    put_count(out, needed)
}

/// Reads what [`put_appended`] wrote after its tag: each voter once, at
/// most [`MOST_VOTERS`], and no more records needed than there are voters.
fn read_appended(reader: &mut Reader<'_>) -> Result<Reply, DecodeError> {
    let term = reader.read()?;
    let index = reader.read()?;
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_VOTERS) {
        return Err(DecodeError::Invalid);
    }
    let mut witnesses = BTreeMap::new();
    for _ in 0..count {
        let voter = NodeId::new(reader.read()?);
        if witnesses.insert(voter, reader.read()?).is_some() {
            return Err(DecodeError::Invalid);
        }
    }
    let needed = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
    if needed > witnesses.len() {
        return Err(DecodeError::Invalid);
    }
    Ok(Reply::Appended {
        term,
        index,
        witnesses,
        needed,
    })
}

/// Writes `witnessed`: a tag, none or some, then the term it was
/// recorded in and the witness's incarnation.
fn put_witnessed(out: &mut Vec<u8>, witnessed: Witnessed) {
    out.push(WITNESSED);
    match witnessed {
        Witnessed::Recorded { term, incarnation } => {
            out.push(SOME);
            out.extend_from_slice(&term.to_le_bytes());
            out.extend_from_slice(&incarnation.to_le_bytes());
        }
        Witnessed::Declined | _ => out.push(NONE),
    }
}

/// Reads what [`put_witnessed`] wrote after its tag.
fn read_witnessed(reader: &mut Reader<'_>) -> Result<Witnessed, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(Witnessed::Declined),
        SOME => Ok(Witnessed::Recorded {
            term: reader.read()?,
            incarnation: reader.read()?,
        }),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Writes a [`Reply::Map`]: the registry, then `count u32 (node u64 peer)*`.
fn put_map(
    out: &mut Vec<u8>,
    registry: &Registry,
    peers: &BTreeMap<NodeId, Peer>,
) -> io::Result<()> {
    out.push(MAPPED);
    registry.encode(out)?;
    put_count(out, peers.len())?;
    for (node, peer) in peers {
        out.extend_from_slice(&node.get().to_le_bytes());
        peer.encode(out);
    }
    Ok(())
}

/// Reads `count u32 (node u64 peer)*`, each node once.
fn read_peers(reader: &mut Reader<'_>) -> Result<BTreeMap<NodeId, Peer>, DecodeError> {
    let mut peers = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let node = NodeId::new(reader.read()?);
        if peers.insert(node, Peer::decode(reader)?).is_some() {
            return Err(DecodeError::Invalid);
        }
    }
    Ok(peers)
}

pub(crate) fn put_count(out: &mut Vec<u8>, len: usize) -> io::Result<()> {
    let count = u32::try_from(len).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

/// Writes `tag` and then `bytes`, length prefixed.
fn put_tagged(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) -> io::Result<()> {
    out.push(tag);
    put_bytes(out, bytes)
}

/// Writes a [`Reply::Values`]: the version read at, then what each key held.
fn put_values(out: &mut Vec<u8>, at: Version, values: &[Option<Vec<u8>>]) -> io::Result<()> {
    out.push(VALUES);
    out.extend_from_slice(&at.get().to_le_bytes());
    put_count(out, values.len())?;
    values
        .iter()
        .try_for_each(|value| put_value(out, value.as_deref()))
}

/// Writes a value that may be absent.
fn put_value(out: &mut Vec<u8>, value: Option<&[u8]>) -> io::Result<()> {
    match value {
        None => out.push(NONE),
        Some(value) => {
            out.push(SOME);
            put_bytes(out, value)?;
        }
    }
    Ok(())
}

/// Writes `tag`, then `keys`, at most [`MOST_LATEST`] of them, as
/// [`read_keys`] reads them.
fn put_keys(out: &mut Vec<u8>, tag: u8, keys: &[Vec<u8>]) -> io::Result<()> {
    out.push(tag);
    put_count(out, keys.len())?;
    keys.iter().try_for_each(|key| put_bytes(out, key))
}

/// Reads keys [`put_keys`] wrote, refusing more than [`MOST_LATEST`].
fn read_keys(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
        return Err(DecodeError::Invalid);
    }
    let mut keys = Vec::new();
    for _ in 0..count {
        keys.push(reader.bytes()?.to_vec());
    }
    Ok(keys)
}

/// Reads a value that may be absent.
fn read_value(reader: &mut Reader<'_>) -> Result<Option<Vec<u8>>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => Ok(Some(reader.bytes()?.to_vec())),
        other => Err(DecodeError::Tag(other)),
    }
}

fn put_node(out: &mut Vec<u8>, tag: u8, node: Option<NodeId>) {
    out.push(tag);
    match node {
        None => out.push(NONE),
        Some(node) => {
            out.push(SOME);
            out.extend_from_slice(&node.get().to_le_bytes());
        }
    }
}

fn read_node(reader: &mut Reader<'_>) -> Result<Option<NodeId>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => Ok(Some(NodeId::new(reader.read()?))),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Appends `read`, tagged.
fn put_read(out: &mut Vec<u8>, read: &GraphRead) {
    out.push(LATEST_GRAPH);
    read.encode(out);
}

/// Appends `body`, tagged.
fn put_body(out: &mut Vec<u8>, tag: u8, body: &impl Body) -> io::Result<()> {
    out.push(tag);
    body.encode(out)
}

/// Appends `window`, of the newest values, tagged.
fn put_window(out: &mut Vec<u8>, window: &Window) -> io::Result<()> {
    out.push(LATEST_RANGE);
    window.encode(out)
}

/// Appends `asked`, of the apps of `area`, tagged.
fn put_within(out: &mut Vec<u8>, area: &Prefix, asked: &Call) -> io::Result<()> {
    put_tagged(out, WITHIN, &area.key(&[]))?;
    asked.encode(out)
}

/// Appends `span`, tagged.
fn put_span(out: &mut Vec<u8>, tag: u8, span: &Span) -> io::Result<()> {
    out.push(tag);
    span.encode(out)
}

/// Appends `entries`, tagged.
fn put_entries(out: &mut Vec<u8>, entries: &[KeyValue]) -> io::Result<()> {
    out.push(ENTRIES);
    put_pairs(out, entries)
}

/// Appends `entries` as [`read_pairs`] reads them.
fn put_pairs(out: &mut Vec<u8>, entries: &[KeyValue]) -> io::Result<()> {
    put_count(out, entries.len())?;
    entries.iter().try_for_each(|(key, value)| {
        put_bytes(out, key)?;
        put_bytes(out, value)
    })
}

/// Reads entries: `count u32 (bytes(key) bytes(value))*`.
fn read_pairs(reader: &mut Reader<'_>) -> Result<Vec<KeyValue>, DecodeError> {
    let mut entries = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        entries.push((reader.bytes()?.to_vec(), reader.bytes()?.to_vec()));
    }
    Ok(entries)
}

/// The keys at the ends of `span`.
fn spanned(span: &Span) -> Option<oleaph_storage::Reach<'_>> {
    let end = match span.end() {
        End::Before(end) => Some(end.as_slice()),
        End::Unbounded | _ => None,
    };
    oleaph_storage::Reach::of(std::iter::once(span.start()).chain(end))
}

/// The keys of `span` as range bounds.
pub(crate) const fn bounds(span: &Span) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(end.as_slice()),
        End::Unbounded | _ => Bound::Unbounded,
    };
    (Bound::Included(span.start()), end)
}

impl From<oleaph_consensus::Error> for Reply {
    fn from(error: oleaph_consensus::Error) -> Self {
        failed(error)
    }
}

/// The reply for a call that failed with `error`.
fn failed(error: oleaph_consensus::Error) -> Reply {
    match error {
        // A lost write never took effect: the caller sends it again to the
        // leader, as to any that did not take it.
        oleaph_consensus::Error::NotLeader { leader }
        | oleaph_consensus::Error::Lost { leader } => Reply::NotLeader(leader),
        // Another member may have room for it.
        oleaph_consensus::Error::Busy => Reply::NoReplica,
        oleaph_consensus::Error::Discarded { leader } => Reply::Discarded(leader),
        oleaph_consensus::Error::Misrouted { shard } => Reply::Misrouted(*shard),
        oleaph_consensus::Error::Storage(oleaph_storage::Error::BatchTooLarge) => Reply::TooLarge,
        other @ (oleaph_consensus::Error::Storage(_) | oleaph_consensus::Error::Failed(_) | _) => {
            Reply::Failed(other.to_string())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
