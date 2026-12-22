//! What a client asks a node, how both are encoded, and how a node answers
//! from its replica of a shard.
//!
//! ```text
//! request = 1 map | 2 shard u64 call
//! call    = 1 begin | 2 get version bytes(key) | 3 scan version span
//!         | 4 propose bytes(command) | 5 submit bytes(order)
//!         | 6 status id[32] u64(expiry) | 7 certified call
//!         | 9 txn u128(id) u8(1 prepared, 2 decided) | 10 grounded bytes(command) count u32 bytes(proof)*
//!         | 11 listed count u32 span* | 12 successions u64(epoch) | 13 divided
//!         | 14 parcel version span | 15 digests span
//!         | 30 neighbors as-of (as `remote/as_of.rs` writes them)
//! reply   = 1 map registry count u32 (node u64 peer)*
//!         | 2 begun shard version | 3 value option(bytes)
//!         | 4 entries count u32 (bytes bytes)* | 5 applied outcome
//!         | 6 not-leader option(u64) | 7 discarded option(u64)
//!         | 8 misrouted shard | 9 refused abort | 10 no-replica
//!         | 11 failed bytes(utf-8) | 12 status status
//!         | 13 certified bytes(certified) | 14 uncertified
//!         | 16 listed bytes | 17 successions bytes
//!         | 18 divided bytes | 19 parcel option(parcel)
//!         | 20 digests count u32 digest[32]*
//!         | 34 neighbors found | 35 unsettled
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
use std::future::Future;
use std::io;
use std::ops::Bound;
use std::time::{Duration, SystemTime};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{Accepted, FastId, GivenUp, NodeId, Peer, Replicated, Wait, Witnessed};
use oleaph_graph::{Neighboring, Neighbors};
use oleaph_meta::Registry;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::group::holds_partition;
use oleaph_storage::{
    Abort, AppName, Command, Cut, Deadline, End, Export, Face, KeyValue, Keys, KvStateOn,
    MAX_PARTS, Medium, MessageId, Outcome, Parcel, ParcelDigest, Script, Span, Spans, Stage, TxnId,
    Unreadable, Unsettled, Version, WriteBatch,
};

mod as_of;
mod chunk;
mod indexing;
#[cfg(feature = "json")]
pub mod json;
mod procedure;
mod query;
mod ranking;
mod rehearse;
mod route;
mod search;
mod writers;

/// The scripts whose calls wrote when this process's leaders last tried
/// them as reads.
static WRITERS: std::sync::LazyLock<writers::Writers> =
    std::sync::LazyLock::new(writers::Writers::default);

pub use self::as_of::AsOf;
pub use self::chunk::{Chunk, ChunkName, MOST_CHUNK, NotAChunkName};
pub use self::indexing::{Indexed, Indexing};
pub use self::procedure::{MOST_PROCEDURES, Procedure};
pub use self::query::Query;
pub use self::ranking::{Ask, MOST_RANKED, Order, Place, Ranked, Ranking, Sorted, Standing};
pub use self::rehearse::{Rehearsal, Rehearse, Rehearsed};
pub use self::route::{Asking, Chosen, Routed};
pub use self::search::{
    ASKED_PASSAGES, Answered, Hit, JUDGE_PATIENCE, Judging, MOST_HITS, MOST_JUDGED, Placed,
    Quality, Search, UnknownQuality,
};

const MAP: u8 = 1;
const SHARD: u8 = 2;
const JUDGE: u8 = 3;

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
const DIVIDE: u8 = 13;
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
const HOLD: u8 = 27;
const CHUNK: u8 = 28;
const LATEST_NEIGHBORS: u8 = 29;
const NEIGHBORS_AS_OF: u8 = 30;
const QUERY: u8 = 31;
const FACE: u8 = 32;
const REHEARSE: u8 = 33;
const DELIVER: u8 = 34;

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
const DIVIDED: u8 = 18;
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
const CHUNKED: u8 = 32;
const NEIGHBORS: u8 = 33;
const NEIGHBORS_THEN: u8 = 34;
const UNSETTLED: u8 = 35;
const FACED: u8 = 36;
const REHEARSED: u8 = 37;

/// The tag of [`Wait::Appended`].
const APPENDED_FIRST: u8 = 0;
/// The tag of [`Wait::Applied`].
const APPLIED_FIRST: u8 = 1;

/// The most voters a [`Reply::Appended`] names.
const MOST_VOTERS: usize = 1 << 8;

/// The most writes a [`Call::Accept`] names as given up on: those within
/// the window below the write, as a client names no more.
const MOST_GIVEN_UP: u64 = FastId::WINDOW;

/// The most spans one [`Call::Listed`] names: as many proofs as a
/// listing holds.
const MAX_SPANS: usize = 16;

/// The most ingresses one [`Call::Watch`] watches: as many as one signed
/// batch carries.
pub(crate) const MOST_WATCHED: usize = 64;

/// The most keys a [`Call::Latest`] reads.
pub const MOST_LATEST: usize = 1 << 10;

/// The most digests a [`Reply::Digests`] lists: a shard that holds more
/// parcels of a span lists the first.
const MAX_DIGESTS: usize = 1024;

/// The most successions one [`Reply::Successions`] holds: a client that
/// gets as many asks again, from the last.
#[cfg(feature = "bft")]
pub(crate) const MAX_SUCCESSIONS: usize = 64;

const SETTLED_APPLIED: u8 = 0;
const SETTLED_MISROUTED: u8 = 1;
const UNAPPLIED: u8 = 2;
const FORBIDDEN: u8 = 3;
const PENDING: u8 = 4;
const EXPIRED: u8 = 5;
const FORGOTTEN: u8 = 6;
const UNGROUNDED: u8 = 7;
#[cfg(feature = "bft")]
const IMPORTED: u8 = 8;
#[cfg(feature = "bft")]
const UNIMPORTED: u8 = 9;
#[cfg(feature = "bft")]
const DRAFTED: u8 = 10;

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
    /// keys' order; at most [`MOST_LATEST`] keys. Members of a committee
    /// may each have applied another version, so a client reads such a
    /// shard with the other two.
    Latest(Vec<Vec<u8>>),
    /// The entries in a span as of the newest version the replica
    /// applied, in key order: [`Call::Scan`] at the version
    /// [`Call::Begin`] gives, in one round, as [`Call::Latest`] reads
    /// keys. A [`Reply::Entries`]. A crash fault tolerant shard's leader
    /// answers it.
    LatestRange(Span),
    /// A read of a sorted set as of the newest version the replica
    /// applied, as [`Call::LatestRange`] reads a span. A
    /// [`Reply::Ranked`]. A crash fault tolerant shard's leader answers it.
    LatestRanking(Ranking),
    /// A read of a list as of the newest version the replica applied, as
    /// [`Call::LatestRanking`] reads a sorted set. A [`Reply::Indexed`].
    /// A crash fault tolerant shard's leader answers it.
    LatestIndexing(Indexing),
    /// A read of a vertex's neighbors in the shard's graph as of the
    /// newest command the replica applied. A [`Reply::Neighbors`]. A crash
    /// fault tolerant shard's leader answers it.
    LatestNeighbors(Neighbors),
    /// Reads of vertices' neighbors in the shard's graph, all as of one
    /// moment: a [`Reply::NeighborsAsOf`]. Reads of several shards as of
    /// one moment see one state of the whole graph.
    NeighborsAsOf(AsOf),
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
    /// The entries in a span at a version, in key order.
    Scan {
        /// The version to read.
        at: Version,
        /// The keys to read.
        span: Span,
    },
    /// Replicate and apply a command.
    Propose(Command),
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
    /// Has the shard take a message an app of another Byzantine fault
    /// tolerant shard sent, on the proof that shard gives of it, which only
    /// a member answers, with a proof of what the message came to: a
    /// [`Reply::Certified`], or [`Reply::Uncertified`] when it is to be
    /// brought again.
    Deliver(MessageId, Vec<u8>),
    /// [`Call::Propose`], with the proofs from other shards that a
    /// Byzantine fault tolerant shard needs to decide a transaction
    /// across shards: each a [`Reply::Certified`]'s bytes. A crash fault
    /// tolerant shard takes the coordinator's word, and the command alone.
    Grounded(Box<Command>, Vec<Vec<u8>>),
    /// Proofs of the keys in each span, all of one state its committee
    /// certified, which a member of a Byzantine fault tolerant registry
    /// gives the shards that follow it: a [`Reply::Listed`]. At most 16
    /// spans.
    Listed(Vec<Span>),
    /// How each epoch after the one named succeeded the one before, as a
    /// member of a Byzantine fault tolerant shard knows: a
    /// [`Reply::Successions`]. A client that believes the committee of
    /// that epoch checks each against the one before.
    Successions(u64),
    /// The split of its span a quorum of a Byzantine fault tolerant
    /// shard's committee endorsed through its blocks, with their
    /// signatures, as a member knows: a [`Reply::Divided`]. The registry
    /// checks the signatures as it records the split.
    Divided,
    /// The first [`Parcel`] of the keys in a span at a version, cut by
    /// [`Cut::DEFAULT`]: a [`Reply::Parcel`]. Asking again for the span
    /// that starts just after its last key gives the next, as one
    /// [`Export`] would, so a span moves a parcel at a time.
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
    /// Where this node routes a question asked in words, among the
    /// procedures the apps of the shard's namespace say they have: a
    /// [`Reply::Routed`]. Any replica answers, outside the shard's
    /// history; a node that routes nothing answers
    /// [`Routed::Abstained`].
    Route(String),
    /// The procedures of the shard's namespace's apps that only read, as
    /// their cards say them: a [`Reply::Procedures`]. Any replica
    /// answers, outside the shard's history; a node that routes nothing
    /// answers none.
    Procedures,
    /// A call of an app that only reads: [`Reply::Applied`] with the
    /// outcome a command's would be, or a refusal of the version.
    Query(Box<Query>),
    /// How an app, as the shard installed it, meets the web: a
    /// [`Reply::Face`].
    Face(AppName),
    /// Runs a call of an app ahead, writing nothing: a
    /// [`Reply::Rehearsed`], or a refusal of the version.
    Rehearse(Box<Rehearse>),
    /// Has the node keep `chunk` of the shard's namespace beside its
    /// replica of the shard, outside the shard's history: a
    /// [`Reply::Held`] once it holds it durably. A node that keeps no
    /// chunks, or holds no replica of the shard, answers
    /// [`Reply::NoReplica`].
    Hold(Chunk),
    /// The chunk of the shard's namespace named so, if the node keeps it
    /// beside its replica of the shard: a [`Reply::Chunk`]. A node that
    /// keeps no chunks, or holds no replica of the shard, answers
    /// [`Reply::NoReplica`].
    Chunk(ChunkName),
    /// The digests of the parcels a shard holds of a span now, in key
    /// order, cut by [`Cut::DEFAULT`] as [`Call::Parcel`] cuts them: a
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

/// What became of an ingress, as a replica of a Byzantine fault tolerant
/// shard knows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    /// Its command applied, or aborted.
    Applied(Outcome),
    /// Its command does not fit the shard as it is: this is the shard.
    Misrouted(Shard),
    /// It changed nothing: its command did not decode, or asked what only
    /// a crash fault tolerant shard does.
    Unapplied,
    /// Its sender may not write to the shard.
    Forbidden,
    /// No decided block held it yet; one still may.
    Pending,
    /// Its expiry passed before a decided block held it: it never applies.
    Expired,
    /// Its expiry is so long past that what became of it is forgotten.
    Forgotten,
    /// It decides a transaction across shards without the proofs the
    /// shard needs: it changed nothing and left no receipt, so it may come
    /// again with them ([`Call::Grounded`]).
    Ungrounded,
    /// It was a step of an import that the shard took: it opened, staged
    /// into or abandoned it. A seal that wrote is [`Status::Applied`].
    #[cfg(feature = "bft")]
    Imported,
    /// It was a step of an import that the shard refused, for the reason
    /// given: it changed nothing.
    #[cfg(feature = "bft")]
    Unimported(oleaph_bft::Unimported),
    /// It was the draft of an import, whose part has this digest.
    #[cfg(feature = "bft")]
    Drafted(oleaph_storage::PartDigest),
}

/// How a node answers a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reply {
    /// The answer to [`Request::Map`].
    Map {
        /// The shards and their replicas.
        registry: Registry,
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
    /// The answer to [`Call::Latest`]: the version read, and the values.
    Values(Version, Vec<Option<Vec<u8>>>),
    /// The answer to [`Call::Scan`].
    Entries(Vec<KeyValue>),
    /// What a [`Ranking`] found.
    Ranked(Ranked),
    /// What an [`Indexing`] found.
    Indexed(Indexed),
    /// What a read of [`Neighbors`] found.
    Neighbors(Neighboring),
    /// The answer to [`Call::NeighborsAsOf`]: what each read found, in
    /// their order.
    NeighborsAsOf(Vec<Neighboring>),
    /// The replica cannot read as of the moment asked for: not yet, or
    /// not any more. A transaction in the way is a [`Reply::Refused`]
    /// for [`Abort::Held`] instead.
    Unsettled(Unsettled),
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
    /// The answer to [`Request::Judge`]: the passages as the judge placed
    /// them, best first.
    Judged(Vec<Placed>),
    /// The answer to [`Call::Route`].
    Routed(Routed),
    /// The answer to [`Call::Procedures`].
    Procedures(Vec<Procedure>),
    /// The answer to [`Call::Face`].
    Face(Face),
    /// The answer to [`Call::Rehearse`].
    Rehearsed(Box<Rehearsed>),
    /// The answer to [`Call::Hold`]: the node holds the chunk so named.
    Held(ChunkName),
    /// The answer to [`Call::Chunk`]: the chunk, or `None` when the node
    /// does not keep it.
    Chunk(Option<Chunk>),
    /// The answer to [`Call::Certified`]: a proof, and its certificate.
    Certified(Vec<u8>),
    /// The member cannot prove its state yet: not enough members attested
    /// it.
    Uncertified,
    /// The answer to [`Call::Listed`]: the proofs, as a listing's bytes.
    Listed(Vec<u8>),
    /// The answer to [`Call::Successions`]: their count, `u32`, then each
    /// succession's bytes.
    Successions(Vec<u8>),
    /// The answer to [`Call::Divided`]: a tag, none or some, then the
    /// split and the signatures.
    Divided(Vec<u8>),
    /// The answer to [`Call::Parcel`]: the first parcel, or none when the
    /// span holds no key at the version.
    Parcel(Option<Parcel>),
    /// The answer to [`Call::Digests`]: their count, `u32`, then each
    /// digest's 32 bytes; at most 1024, the first.
    Digests(Vec<ParcelDigest>),
    /// The answer to [`Call::Accept`] while the write is not applied yet:
    /// the leader holds it durably at `index` of its log, in `term`, and
    /// these are its voters, at most 256, `needed` of whom, the leader
    /// among them, must record it.
    Appended {
        /// The leader's term.
        term: u64,
        /// Where it went.
        index: u64,
        /// The leader's voters.
        voters: BTreeSet<NodeId>,
        /// How many records make it done: at least one, at most every
        /// voter's.
        needed: usize,
    },
    /// The answer to [`Call::Witness`].
    Witnessed(Witnessed),
}

impl Request {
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
}

impl Progress {
    /// Whether a transaction at `stage` came this far.
    #[must_use]
    pub const fn is_reached_at(self, stage: Stage) -> bool {
        match self {
            Self::Prepared => true,
            Self::Decided => matches!(stage, Stage::Decided { .. }),
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Prepared => 1,
            Self::Decided => 2,
        }
    }

    const fn of(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            1 => Ok(Self::Prepared),
            2 => Ok(Self::Decided),
            _ => Err(DecodeError::Invalid),
        }
    }
}

impl Call {
    /// The keys it reads, from the first to the last, if it reads keys of
    /// the shard as its leader: where it falls among them. A span with no
    /// end reaches from its start only.
    #[must_use]
    pub fn reads(&self) -> Option<oleaph_storage::Reach<'_>> {
        match self {
            Self::Get { key, .. } => oleaph_storage::Reach::of([key.as_slice()]),
            Self::Latest(keys) | Self::Await { keys, .. } => {
                oleaph_storage::Reach::of(keys.iter().map(Vec::as_slice))
            }
            Self::LatestRange(span) | Self::Scan { span, .. } => {
                let end = match span.end() {
                    End::Before(end) => Some(end.as_slice()),
                    End::Unbounded | _ => None,
                };
                oleaph_storage::Reach::of(std::iter::once(span.start()).chain(end))
            }
            Self::LatestRanking(ranking) => oleaph_storage::Reach::of([ranking.key()]),
            Self::LatestIndexing(indexing) => oleaph_storage::Reach::of([indexing.key()]),
            // A graph's partitions are not keys.
            Self::LatestNeighbors(_)
            | Self::NeighborsAsOf(_)
            | Self::Begin
            | Self::Propose(_)
            | Self::Submit(_)
            | Self::Status { .. }
            | Self::Watch { .. }
            | Self::Certified(_)
            | Self::Txn(..)
            | Self::Deliver(..)
            | Self::Grounded(..)
            | Self::Listed(_)
            | Self::Successions(_)
            | Self::Divided { .. }
            | Self::Parcel { .. }
            | Self::Digests { .. }
            | Self::Search(_)
            | Self::Route(_)
            | Self::Procedures
            | Self::Query(_)
            | Self::Face(_)
            | Self::Rehearse(_)
            | Self::Hold(_)
            | Self::Chunk(_)
            | Self::Accept { .. }
            | Self::Witness { .. } => None,
        }
    }

    /// Whether asking again, when it is not known whether the first was
    /// answered, does nothing more than asking once: see
    /// [`Command::is_repeatable`]. A committee knows an order it is given
    /// again, and the fast path a write.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        !matches!(self, Self::Propose(command) if !command.is_repeatable())
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Begin => out.push(BEGIN),
            Self::Get { at, key } => {
                out.push(GET);
                out.extend_from_slice(&at.get().to_le_bytes());
                put_bytes(out, key)?;
            }
            Self::Latest(keys) => put_keys(out, LATEST, keys)?,
            Self::Await { keys, within } => {
                put_keys(out, AWAIT, keys)?;
                out.extend_from_slice(&millis(*within).to_le_bytes());
            }
            Self::LatestRange(span) => {
                out.push(LATEST_RANGE);
                span.encode(out)?;
            }
            Self::LatestRanking(ranking) => {
                out.push(LATEST_RANKING);
                ranking.encode(out)?;
            }
            Self::LatestIndexing(indexing) => {
                out.push(LATEST_INDEXING);
                indexing.encode(out)?;
            }
            Self::LatestNeighbors(neighbors) => put_neighbors(out, neighbors),
            Self::NeighborsAsOf(asked) => asked.encode(out)?,
            Self::Search(search) => search.encode(out)?,
            Self::Route(question) => put_tagged(out, ROUTE, question.as_bytes())?,
            Self::Procedures => out.push(CARDS),
            Self::Query(query) => query.encode(out)?,
            Self::Rehearse(asked) => asked.encode(out)?,
            Self::Face(app) => put_tagged(out, FACE, app.as_str().as_bytes())?,
            Self::Hold(chunk) => chunk::put_chunk(out, HOLD, chunk)?,
            Self::Chunk(name) => chunk::put_name(out, CHUNK, *name),
            Self::Scan { at, span } => put_span_at(out, SCAN, *at, span)?,
            Self::Propose(command) => {
                out.push(PROPOSE);
                let encoded = command.clone().encode().map_err(io::Error::other)?;
                put_bytes(out, encoded.payload())?;
            }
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
            Self::Deliver(id, proof) => {
                out.push(DELIVER);
                out.extend_from_slice(id.bytes());
                put_bytes(out, proof)?;
            }
            Self::Grounded(command, proofs) => {
                out.push(GROUNDED);
                let encoded = command.clone().encode().map_err(io::Error::other)?;
                put_bytes(out, encoded.payload())?;
                put_count(out, proofs.len())?;
                proofs.iter().try_for_each(|proof| put_bytes(out, proof))?;
            }
            Self::Listed(spans) => {
                out.push(LIST);
                put_count(out, spans.len())?;
                spans.iter().try_for_each(|span| span.encode(out))?;
            }
            Self::Successions(epoch) => {
                out.push(SUCCEED);
                out.extend_from_slice(&epoch.to_le_bytes());
            }
            Self::Divided => out.push(DIVIDE),
            Self::Parcel { at, span } => put_span_at(out, PARCEL, *at, span)?,
            Self::Digests(span) => {
                out.push(DIGESTS);
                span.encode(out)?;
            }
            Self::Accept {
                id,
                given_up,
                batch,
                wait,
            } => {
                put_fast(out, ACCEPT, *id, batch)?;
                out.push(match wait {
                    Wait::Appended => APPENDED_FIRST,
                    Wait::Applied | _ => APPLIED_FIRST,
                });
                let seqs: Vec<u64> = given_up.clone().into_iter().collect();
                put_count(out, seqs.len())?;
                for seq in seqs {
                    out.extend_from_slice(&seq.to_le_bytes());
                }
            }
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
            | Self::Status { .. }
            | Self::Txn(..)
            | Self::Deliver(..) => true,
            // One proof shows one key's newest value, not several.
            Self::Latest(keys) => keys.len() == 1,
            Self::LatestRange(_)
            | Self::LatestRanking(_)
            | Self::LatestIndexing(_)
            | Self::LatestNeighbors(_)
            | Self::NeighborsAsOf(_)
            | Self::Await { .. }
            | Self::Propose(_)
            | Self::Submit(_)
            | Self::Watch { .. }
            | Self::Certified(_)
            | Self::Grounded(..)
            | Self::Listed(_)
            | Self::Successions(_)
            | Self::Divided
            | Self::Parcel { .. }
            | Self::Search(_)
            | Self::Route(_)
            | Self::Procedures
            | Self::Query(_)
            | Self::Face(_)
            | Self::Rehearse(_)
            | Self::Hold(_)
            | Self::Chunk(_)
            | Self::Digests(_)
            | Self::Accept { .. }
            | Self::Witness { .. } => false,
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            BEGIN => Ok(Self::Begin),
            GET => Ok(Self::Get {
                at: Version::new(reader.read()?),
                key: reader.bytes()?.to_vec(),
            }),
            LATEST => Ok(Self::Latest(read_keys(reader)?)),
            AWAIT => Ok(Self::Await {
                keys: read_keys(reader)?,
                within: Duration::from_millis(reader.read()?),
            }),
            LATEST_RANGE => Ok(Self::LatestRange(Span::decode(reader)?)),
            LATEST_RANKING => Ok(Self::LatestRanking(Ranking::decode(reader)?)),
            LATEST_INDEXING => Ok(Self::LatestIndexing(Indexing::decode(reader)?)),
            LATEST_NEIGHBORS => Ok(Self::LatestNeighbors(Neighbors::decode(reader)?)),
            NEIGHBORS_AS_OF => Ok(Self::NeighborsAsOf(AsOf::decode(reader)?)),
            SEARCH => Ok(Self::Search(Search::decode(reader)?)),
            ROUTE => Ok(Self::Route(route::read_route(reader)?)),
            CARDS => Ok(Self::Procedures),
            QUERY => Ok(Self::Query(Box::new(Query::decode(reader)?))),
            REHEARSE => Ok(Self::Rehearse(Box::new(Rehearse::decode(reader)?))),
            FACE => query::read_app(reader).map(Self::Face),
            HOLD => Ok(Self::Hold(Chunk::decode(reader)?)),
            CHUNK => Ok(Self::Chunk(ChunkName::decode(reader)?)),
            SCAN => Ok(Self::Scan {
                at: Version::new(reader.read()?),
                span: Span::decode(reader)?,
            }),
            PROPOSE => Ok(Self::Propose(Command::decode(reader.bytes()?)?)),
            SUBMIT => Ok(Self::Submit(reader.bytes()?.to_vec())),
            STATUS => Ok(Self::Status {
                ingress: reader.read()?,
                expiry: reader.read()?,
            }),
            WATCH => read_watch(reader),
            // One level deep: what is certified is a read or a status.
            CERTIFY => {
                let call = Self::decode(reader)?;
                if call.is_provable() {
                    Ok(Self::Certified(Box::new(call)))
                } else {
                    Err(DecodeError::Invalid)
                }
            }
            TXN => read_txn(reader),
            DELIVER => {
                let id = MessageId::new(reader.read()?);
                Ok(Self::Deliver(id, reader.bytes()?.to_vec()))
            }
            GROUNDED => {
                let command = Command::decode(reader.bytes()?)?;
                let count = reader.read::<u32>()?;
                if usize::try_from(count).map_or(true, |count| count > MAX_PARTS) {
                    return Err(DecodeError::Invalid);
                }
                let mut proofs = Vec::new();
                for _ in 0..count {
                    proofs.push(reader.bytes()?.to_vec());
                }
                Ok(Self::Grounded(Box::new(command), proofs))
            }
            LIST => read_listed(reader),
            SUCCEED => Ok(Self::Successions(reader.read()?)),
            PARCEL => Ok(Self::Parcel {
                at: Version::new(reader.read()?),
                span: Span::decode(reader)?,
            }),
            DIVIDE => Ok(Self::Divided),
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
            | Self::Neighbors(_)
            | Self::NeighborsAsOf(_)
            | Self::Unsettled(_)
            | Self::Parcel(_)
            | Self::Digests(_)
            | Self::Applied(_)
            | Self::Misrouted(_)
            | Self::Refused(_)
            | Self::Failed(_)
            | Self::Status(_)
            | Self::Statuses(_)
            | Self::Found(..)
            | Self::Judged(_)
            | Self::Routed(_)
            | Self::Procedures(_)
            | Self::Face(_)
            | Self::Rehearsed(_)
            | Self::Held(_)
            | Self::Chunk(_)
            | Self::Certified(_)
            | Self::Uncertified
            | Self::Listed(_)
            | Self::Successions(_)
            | Self::Divided(_)
            | Self::Appended { .. }
            | Self::Witnessed(_) => None,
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
            Self::Map { registry, peers } => {
                out.push(MAPPED);
                registry.encode(&mut out)?;
                put_count(&mut out, peers.len())?;
                for (node, peer) in peers {
                    out.extend_from_slice(&node.get().to_le_bytes());
                    peer.encode(&mut out);
                }
            }
            Self::Begun { shard, at } => {
                out.push(BEGUN);
                shard.encode(&mut out)?;
                out.extend_from_slice(&at.get().to_le_bytes());
            }
            Self::Value(value) => {
                out.push(VALUE);
                put_value(&mut out, value.as_deref())?;
            }
            Self::Values(at, values) => {
                out.push(VALUES);
                out.extend_from_slice(&at.get().to_le_bytes());
                put_count(&mut out, values.len())?;
                values
                    .iter()
                    .try_for_each(|value| put_value(&mut out, value.as_deref()))?;
            }
            Self::Entries(entries) => {
                out.push(ENTRIES);
                put_count(&mut out, entries.len())?;
                for (key, value) in entries {
                    put_bytes(&mut out, key)?;
                    put_bytes(&mut out, value)?;
                }
            }
            Self::Applied(outcome) => {
                out.push(APPLIED);
                outcome.encode(&mut out).map_err(io::Error::other)?;
            }
            Self::Ranked(ranked) => put_ranked(&mut out, ranked)?,
            Self::Indexed(indexed) => put_indexed(&mut out, indexed)?,
            Self::Neighbors(found) => {
                out.push(NEIGHBORS);
                oleaph_graph::found::encode(found, &mut out).map_err(io::Error::other)?;
            }
            Self::NeighborsAsOf(found) => as_of::put_found(&mut out, found)?,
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
            Self::Failed(reason) => put_tagged(&mut out, FAILED, reason.as_bytes())?,
            Self::Status(status) => {
                out.push(STATUSED);
                status.encode(&mut out)?;
            }
            Self::Statuses(statuses) => put_statuses(&mut out, statuses)?,
            Self::Found(shard, hits) => search::put_found(&mut out, shard, hits)?,
            Self::Judged(placed) => search::put_judged(&mut out, placed)?,
            Self::Routed(routed) => routed.encode(&mut out)?,
            Self::Rehearsed(rehearsed) => rehearsed.encode(&mut out)?,
            Self::Face(face) => query::put_face(&mut out, *face),
            Self::Procedures(procedures) => procedure::put_procedures(&mut out, procedures)?,
            Self::Held(name) => chunk::put_name(&mut out, HELD, *name),
            Self::Chunk(found) => {
                out.push(CHUNKED);
                chunk::put_found(&mut out, found.as_ref())?;
            }
            Self::Certified(certified) => put_tagged(&mut out, CERTIFIED, certified)?,
            Self::Uncertified => out.push(UNCERTIFIED),
            Self::Listed(listed) => put_tagged(&mut out, LISTED, listed)?,
            Self::Successions(successions) => put_tagged(&mut out, SUCCEEDED, successions)?,
            Self::Divided(divided) => put_tagged(&mut out, DIVIDED, divided)?,
            Self::Parcel(parcel) => put_parcel(&mut out, parcel.as_ref())?,
            Self::Digests(digests) => {
                out.push(DIGESTED);
                put_count(&mut out, digests.len())?;
                for digest in digests {
                    out.extend_from_slice(digest.as_bytes());
                }
            }
            Self::Appended {
                term,
                index,
                voters,
                needed,
            } => put_appended(&mut out, (*term, *index), voters, *needed)?,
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
                registry: Registry::decode(&mut reader)?,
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
            ENTRIES => {
                let mut entries = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    entries.push((reader.bytes()?.to_vec(), reader.bytes()?.to_vec()));
                }
                Self::Entries(entries)
            }
            APPLIED => Self::Applied(Outcome::decode(&mut reader)?),
            RANKED => Self::Ranked(Ranked::decode(&mut reader)?),
            INDEXED => Self::Indexed(Indexed::decode(&mut reader)?),
            NEIGHBORS => Self::Neighbors(oleaph_graph::found::decode(&mut reader)?),
            NEIGHBORS_THEN => Self::NeighborsAsOf(as_of::read_found(&mut reader)?),
            UNSETTLED => Self::Unsettled(as_of::read_unsettled(&mut reader)?),
            NOT_LEADER => Self::NotLeader(read_node(&mut reader)?),
            DISCARDED => Self::Discarded(read_node(&mut reader)?),
            MISROUTED => Self::Misrouted(Shard::decode(&mut reader)?),
            REFUSED => Self::Refused(Abort::decode(&mut reader)?),
            NO_REPLICA => Self::NoReplica,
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
            JUDGED => Self::Judged(search::read_judged(&mut reader)?),
            ROUTED => Self::Routed(Routed::decode(&mut reader)?),
            REHEARSED => Self::Rehearsed(Box::new(Rehearsed::decode(&mut reader)?)),
            FACED => Self::Face(query::read_face(&mut reader)?),
            PROCEDURES => Self::Procedures(procedure::read_procedures(&mut reader)?),
            HELD => Self::Held(ChunkName::decode(&mut reader)?),
            CHUNKED => Self::Chunk(chunk::read_found(&mut reader)?),
            CERTIFIED => Self::Certified(reader.bytes()?.to_vec()),
            UNCERTIFIED => Self::Uncertified,
            LISTED => Self::Listed(reader.bytes()?.to_vec()),
            SUCCEEDED => Self::Successions(reader.bytes()?.to_vec()),
            DIVIDED => Self::Divided(reader.bytes()?.to_vec()),
            PARCELED => Self::Parcel(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Parcel::decode(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            DIGESTED => Self::Digests(read_digests(&mut reader)?),
            APPENDED => read_appended(&mut reader)?,
            WITNESSED => Self::Witnessed(match reader.read::<u8>()? {
                NONE => Witnessed::Declined,
                SOME => Witnessed::Recorded(reader.read()?),
                other => return Err(DecodeError::Tag(other)),
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(reply)
    }
}

/// Appends [`Reply::Statuses`] with `statuses`.
/// The call tagged `tag` that names `span` at the version `at`.
fn put_span_at(out: &mut Vec<u8>, tag: u8, at: Version, span: &Span) -> io::Result<()> {
    out.push(tag);
    out.extend_from_slice(&at.get().to_le_bytes());
    span.encode(out)
}

/// A [`Call::Txn`], after its tag.
fn read_txn(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let id = TxnId::new(reader.read()?);
    Ok(Call::Txn(id, Progress::of(reader.read()?)?))
}

/// A [`Call::Listed`], after its tag.
fn read_listed(reader: &mut Reader<'_>) -> Result<Call, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_SPANS) {
        return Err(DecodeError::Invalid);
    }
    let mut spans = Vec::new();
    for _ in 0..count {
        spans.push(Span::decode(reader)?);
    }
    Ok(Call::Listed(spans))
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

fn put_statuses(out: &mut Vec<u8>, statuses: &[Status]) -> io::Result<()> {
    out.push(STATUSES);
    put_count(out, statuses.len())?;
    statuses.iter().try_for_each(|status| status.encode(out))
}

impl Status {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Applied(outcome) => {
                out.push(SETTLED_APPLIED);
                outcome.encode(out).map_err(io::Error::other)?;
            }
            Self::Misrouted(shard) => {
                out.push(SETTLED_MISROUTED);
                shard.encode(out)?;
            }
            Self::Unapplied => out.push(UNAPPLIED),
            Self::Forbidden => out.push(FORBIDDEN),
            Self::Pending => out.push(PENDING),
            Self::Expired => out.push(EXPIRED),
            Self::Forgotten => out.push(FORGOTTEN),
            Self::Ungrounded => out.push(UNGROUNDED),
            #[cfg(feature = "bft")]
            Self::Imported => out.push(IMPORTED),
            #[cfg(feature = "bft")]
            Self::Unimported(unimported) => {
                out.push(UNIMPORTED);
                unimported.encode(out);
            }
            #[cfg(feature = "bft")]
            Self::Drafted(part) => {
                out.push(DRAFTED);
                out.extend_from_slice(part.as_bytes());
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SETTLED_APPLIED => Ok(Self::Applied(Outcome::decode(reader)?)),
            SETTLED_MISROUTED => Ok(Self::Misrouted(Shard::decode(reader)?)),
            UNAPPLIED => Ok(Self::Unapplied),
            FORBIDDEN => Ok(Self::Forbidden),
            PENDING => Ok(Self::Pending),
            EXPIRED => Ok(Self::Expired),
            FORGOTTEN => Ok(Self::Forgotten),
            UNGROUNDED => Ok(Self::Ungrounded),
            #[cfg(feature = "bft")]
            IMPORTED => Ok(Self::Imported),
            #[cfg(feature = "bft")]
            UNIMPORTED => Ok(Self::Unimported(oleaph_bft::Unimported::decode(reader)?)),
            #[cfg(feature = "bft")]
            DRAFTED => Ok(Self::Drafted(oleaph_storage::PartDigest::new(
                reader.read()?,
            ))),
            other => Err(DecodeError::Tag(other)),
        }
    }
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
/// `term`, with `voters`: a tag, `term u64 index u64 count u32 voter u64*`.
fn put_appended(
    out: &mut Vec<u8>,
    (term, index): (u64, u64),
    voters: &BTreeSet<NodeId>,
    needed: usize,
) -> io::Result<()> {
    out.push(APPENDED);
    out.extend_from_slice(&term.to_le_bytes());
    out.extend_from_slice(&index.to_le_bytes());
    put_count(out, voters.len())?;
    for voter in voters {
        out.extend_from_slice(&voter.get().to_le_bytes());
    }
    put_count(out, needed)
}

/// Reads what [`put_appended`] wrote after its tag: each voter once, at
/// most [`MOST_VOTERS`], and from one to every voter's records needed.
fn read_appended(reader: &mut Reader<'_>) -> Result<Reply, DecodeError> {
    let term = reader.read()?;
    let index = reader.read()?;
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_VOTERS) {
        return Err(DecodeError::Invalid);
    }
    let mut voters = BTreeSet::new();
    for _ in 0..count {
        if !voters.insert(NodeId::new(reader.read()?)) {
            return Err(DecodeError::Invalid);
        }
    }
    let needed = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
    if needed == 0 || needed > voters.len() {
        return Err(DecodeError::Invalid);
    }
    Ok(Reply::Appended {
        term,
        index,
        voters,
        needed,
    })
}

/// Writes `parcel`: a tag, none or some, then the parcel.
fn put_parcel(out: &mut Vec<u8>, parcel: Option<&Parcel>) -> io::Result<()> {
    out.push(PARCELED);
    match parcel {
        None => out.push(NONE),
        Some(parcel) => {
            out.push(SOME);
            parcel.encode(out)?;
        }
    }
    Ok(())
}

/// Writes `witnessed`: a tag, none or some, then the term it was
/// recorded in.
fn put_witnessed(out: &mut Vec<u8>, witnessed: Witnessed) {
    out.push(WITNESSED);
    match witnessed {
        Witnessed::Recorded(term) => {
            out.push(SOME);
            out.extend_from_slice(&term.to_le_bytes());
        }
        Witnessed::Declined | _ => out.push(NONE),
    }
}

/// Reads `count u32 digest[32]*`, at most [`MAX_DIGESTS`].
fn read_digests(reader: &mut Reader<'_>) -> Result<Vec<ParcelDigest>, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_DIGESTS) {
        return Err(DecodeError::Invalid);
    }
    let mut digests = Vec::new();
    for _ in 0..count {
        digests.push(ParcelDigest::new(reader.read()?));
    }
    Ok(digests)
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

/// Sends a [`Request`] to a node and reads its [`Reply`]: the transport's
/// side of a client.
pub trait Reach: Sync {
    /// Sends `request` to `node`, reached as `peer`, which answers it.
    ///
    /// # Errors
    ///
    /// Of kind [`io::ErrorKind::NotConnected`] when `node` did not get
    /// `request`; of any other, it may have.
    fn reach(
        &self,
        node: NodeId,
        peer: &Peer,
        request: &Request,
    ) -> impl Future<Output = io::Result<Reply>> + Send;
}

/// Runs `call` on `replica`, this node's replica of the shard, as its
/// leader would: what a node answers a client.
///
/// A read checks the shard's span after it reads. A shard's span only
/// shrinks, so a key still in it afterwards was in it while it was read.
pub async fn answer(replica: &impl Replicated, call: Call) -> Reply {
    match call {
        Call::Begin => match replica.read(|state| KvStateOn::version(state.kv())).await {
            Ok(at) => Reply::Begun {
                shard: replica.shard(),
                at,
            },
            Err(error) => failed(error),
        },
        Call::Get { at, key } => get(replica, at, &key).await,
        // Here the leader looks once; a node that serves clients keeps
        // the caller waiting, and looks again as the shard is written.
        Call::Latest(keys) | Call::Await { keys, .. } => latest(replica, &keys).await,
        Call::LatestRange(span) => latest_range(replica, &span).await,
        Call::LatestRanking(ranking) => latest_ranking(replica, &ranking).await,
        Call::LatestIndexing(indexing) => latest_indexing(replica, &indexing).await,
        Call::LatestNeighbors(neighbors) => latest_neighbors(replica, &neighbors).await,
        // Boxed as a proposal is: it may move the shard's clock on.
        Call::NeighborsAsOf(asked) => Box::pin(asked.lead(replica)).await,
        // A replica keeps no index of its own, nor chunks: the node
        // beside it does.
        Call::Search(_) | Call::Hold(_) | Call::Chunk(_) => Reply::NoReplica,
        // Nor routes: the node beside it does, as it reads its apps.
        Call::Route(_) => Reply::Routed(Routed::Abstained),
        Call::Procedures => Reply::Procedures(Vec::new()),
        Call::Query(asked) => {
            Box::pin(asked.answer(replica, Deadline::of(SystemTime::now()))).await
        }
        Call::Rehearse(asked) => {
            Box::pin(asked.answer(replica, Deadline::of(SystemTime::now()))).await
        }
        Call::Face(app) => query::face(replica, &app).await,
        Call::Scan { at, span } => {
            let (start, end) = bounds(&span);
            let read = replica
                .read(|state| {
                    let kv = state.kv();
                    Ok(match kv.view(at) {
                        Ok(view) => Ok(view
                            .range(start, end)
                            .map(|entry| entry.map(|(key, value)| (key.to_vec(), value.to_vec())))
                            .collect::<Result<_, _>>()?),
                        Err(unreadable) => Err(unreadable),
                    })
                })
                .await;
            held(replica, |held| held.holds(start, end), read, Reply::Entries)
        }
        Call::Parcel { at, span } => {
            let (start, end) = bounds(&span);
            let mut export = Export::new(span.clone(), at, Cut::DEFAULT);
            let read = replica.read(|state| export.next_parcel(state.kv())).await;
            held(replica, |held| held.holds(start, end), read, Reply::Parcel)
        }
        Call::Digests(span) => {
            let (start, end) = bounds(&span);
            let read = replica
                .read(|state| digests(state.kv(), span.clone()))
                .await;
            held(replica, |held| held.holds(start, end), read, Reply::Digests)
        }
        // Boxed: its read and its proposal would make every call's
        // future larger.
        Call::Propose(Command::Script(script)) => Box::pin(scripted(replica, script)).await,
        Call::Propose(Command::Call(call)) => Box::pin(called(replica, call)).await,
        Call::Propose(command) => propose(replica, command).await,
        Call::Accept {
            id,
            given_up,
            batch,
            wait,
        } => match replica.accept(id, given_up, batch, wait).await {
            Ok(Accepted::Appended {
                term,
                index,
                voters,
                needed,
            }) => Reply::Appended {
                term,
                index,
                voters,
                needed,
            },
            Ok(Accepted::Applied(outcome)) => Reply::Applied(outcome),
            Ok(other) => Reply::Failed(format!("accepted as {other:?}")),
            Err(error) => failed(error),
        },
        Call::Witness { id, batch } => match replica.witness(id, batch).await {
            Ok(witnessed) => Reply::Witnessed(witnessed),
            Err(error) => failed(error),
        },
        // A crash fault tolerant shard takes the coordinator's word.
        Call::Grounded(command, _) => propose(replica, *command).await,
        Call::Submit(_) | Call::Status { .. } | Call::Watch { .. } => {
            Reply::Failed("only a Byzantine fault tolerant shard takes signed ingress".to_owned())
        }
        Call::Certified(_)
        | Call::Txn(..)
        | Call::Deliver(..)
        | Call::Listed(_)
        | Call::Successions(_)
        | Call::Divided => {
            Reply::Failed("only a Byzantine fault tolerant shard proves its state".to_owned())
        }
    }
}

/// What `replica` did with `command`.
async fn propose(replica: &impl Replicated, command: Command) -> Reply {
    match replica.propose(command).await {
        Ok(outcome) => Reply::Applied(outcome),
        Err(error) => failed(error),
    }
}

/// The answer to a proposal of `script`: as a read, when it would write
/// nothing on the newest values, otherwise replicated. A script that
/// writes nothing changes no state, so ordering it in the log adds a
/// round of consensus and an fsync to what is a read: a pop of an empty
/// list, a `SET NX` of a key that is set, a decrement that would go
/// below its floor. It reads as [`Call::Latest`] does, so it is as
/// fresh. A script that watches keys, or meets a transaction prepared
/// here, goes through the log as before: the log decides those.
async fn scripted(replica: &impl Replicated, script: Script) -> Reply {
    let moment = Deadline::of(SystemTime::now());
    let read = replica
        .read(|state| unwritten(state.kv(), &script, moment))
        .await;
    match read {
        Ok(Ok(Some(outcome))) if holds_all(replica.shard().keys(), &script) => {
            Reply::Applied(outcome)
        }
        Ok(Ok(_)) => propose(replica, Command::Script(script)).await,
        Ok(Err(error)) => failed(oleaph_consensus::Error::Failed(Box::new(error))),
        Err(error) => failed(error),
    }
}

/// Whether `held` holds every key `script` touches.
fn holds_all(held: &Spans, script: &Script) -> bool {
    script.keys().all(|key| held.contains(key))
}

/// What `script` comes to on `kv`'s newest values, judged at `moment` or
/// later, if it writes nothing there: `None` when it would write, watches
/// keys, or `kv` holds a prepared transaction.
fn unwritten<M: Medium>(
    kv: &KvStateOn<M>,
    script: &Script,
    moment: Deadline,
) -> Result<Option<Outcome>, M::Error> {
    if script.watch().is_some() || kv.is_locked() {
        return Ok(None);
    }
    let mut holding = kv;
    Ok(match script.run(moment.max(kv.now()), &mut holding)? {
        Ok((batch, _)) if !batch.is_empty() => None,
        Ok((_, answers)) => Some(Outcome::Ran {
            at: kv.version(),
            answers,
        }),
        Err(failure) => Some(Outcome::Aborted(Abort::Failed(failure))),
    })
}

/// The answer to a proposal of `call`: as a read, when it would write
/// nothing on the newest values, as [`scripted`] answers a script. A
/// call that carries its body writes it, so goes through the log; one
/// whose body the shard lacks is answered so at once, and its gateway
/// sends the body. A call of a script that wrote when last tried goes
/// through the log without a try, for a while ([`writers`]).
async fn called(replica: &impl Replicated, call: oleaph_storage::Call) -> Reply {
    if !WRITERS.tries(&call) {
        return propose(replica, Command::Call(call)).await;
    }
    let moment = Deadline::of(SystemTime::now());
    let held = replica.shard().keys().clone();
    let read = replica
        .read(|state| {
            let kv = state.kv();
            unwritten_call(kv, &kv.opened(&call, &held), moment)
        })
        .await;
    match read {
        Ok(Ok(Some(outcome))) if call.fits(replica.shard().keys()) => Reply::Applied(outcome),
        Ok(Ok(None)) => {
            // A call that carries its body writes the body, whatever the
            // script does.
            if call.body().is_none() {
                WRITERS.wrote(&call);
            }
            propose(replica, Command::Call(call)).await
        }
        Ok(Ok(Some(_))) => propose(replica, Command::Call(call)).await,
        Ok(Err(error)) => failed(oleaph_consensus::Error::Failed(Box::new(error))),
        Err(error) => failed(error),
    }
}

/// What `call` comes to on `kv`'s newest values, judged at `moment` or
/// later, if it writes nothing there: `None` when it would write, or
/// `kv` holds a prepared transaction.
fn unwritten_call<M: Medium>(
    kv: &KvStateOn<M>,
    call: &oleaph_storage::Call,
    moment: Deadline,
) -> Result<Option<Outcome>, M::Error> {
    if kv.is_locked() {
        return Ok(None);
    }
    let kept = match kv.resolve(call) {
        Ok(resolved) => resolved,
        Err(abort) => return Ok(Some(Outcome::Aborted(abort))),
    };
    let mut holding = kv;
    Ok(match call.run(moment.max(kv.now()), &mut holding, &kept)? {
        Ok(ran) => {
            let keeps = ran.keeps().is_some();
            match ran.into_parts() {
                (_, _, _, Some(key)) => Some(Outcome::Aborted(Abort::Undeclared(key))),
                // A call that asks for outcalls or publishes goes through
                // the log, even when it writes nothing: the log keeps the
                // outcalls, and the leader tells what is published as it
                // applies the call.
                (reply, writes, asked, None) if writes.is_empty() && asked.is_empty() && !keeps => {
                    Some(Outcome::Called {
                        at: kv.version(),
                        reply,
                    })
                }
                (_, _, _, None) => None,
            }
        }
        Err(abort) => Some(Outcome::Aborted(abort)),
    })
}

/// The answer to [`Call::Get`] of `key` at version `at`.
async fn get(replica: &impl Replicated, at: Version, key: &[u8]) -> Reply {
    let read = replica
        .read(|state| {
            let kv = state.kv();
            Ok(match kv.view(at) {
                Ok(view) => Ok(view.get(key)?.as_deref().map(<[u8]>::to_vec)),
                Err(unreadable) => Err(unreadable),
            })
        })
        .await;
    held(replica, |span| span.contains(key), read, Reply::Value)
}

/// The answer to [`Call::Latest`] of `keys`: the newest version the
/// replica applied, and what each key holds at it.
async fn latest(replica: &impl Replicated, keys: &[Vec<u8>]) -> Reply {
    let read = replica
        .read(|state| {
            let kv = state.kv();
            // The leader's clock: nothing applied since the newest
            // version, so the read may judge deadlines by it.
            let latest = kv.latest_by(Deadline::of(SystemTime::now()));
            let values = keys
                .iter()
                .map(|key| Ok(latest.get(key)?.as_deref().map(<[u8]>::to_vec)))
                .collect::<Result<_, _>>()?;
            Ok(Ok::<_, Unreadable>((kv.version(), values)))
        })
        .await;
    let holds = |held: &Spans| keys.iter().all(|key| held.contains(key));
    held(replica, holds, read, |(at, values)| {
        Reply::Values(at, values)
    })
}

/// The answer to [`Call::LatestRange`] of `span`: the entries in it as
/// of the newest version the replica applied.
async fn latest_range(replica: &impl Replicated, span: &Span) -> Reply {
    let (start, end) = bounds(span);
    let read = replica
        .read(|state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(Deadline::of(SystemTime::now()));
            let entries = latest
                .range(start, end)
                .map(|entry| entry.map(|(key, value)| (key.to_vec(), value.to_vec())))
                .collect::<Result<_, _>>()?;
            Ok(Ok::<_, Unreadable>(entries))
        })
        .await;
    held(replica, |held| held.holds(start, end), read, Reply::Entries)
}

/// Appends a read of `neighbors`, tagged.
fn put_neighbors(out: &mut Vec<u8>, neighbors: &Neighbors) {
    out.push(LATEST_NEIGHBORS);
    neighbors.encode(out);
}

/// Appends `ranked`, tagged.
fn put_ranked(out: &mut Vec<u8>, ranked: &Ranked) -> io::Result<()> {
    out.push(RANKED);
    ranked.encode(out)
}

/// Appends `indexed`, tagged.
fn put_indexed(out: &mut Vec<u8>, indexed: &Indexed) -> io::Result<()> {
    out.push(INDEXED);
    indexed.encode(out)
}

/// The answer to [`Call::LatestRanking`]: what `ranking` finds as of the
/// newest version the replica applied.
async fn latest_ranking(replica: &impl Replicated, ranking: &Ranking) -> Reply {
    let read = replica
        .read(|state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(Deadline::of(SystemTime::now()));
            Ok(Ok::<_, Unreadable>(ranking.read(&latest)?))
        })
        .await;
    let key = ranking.key();
    held(replica, |span| span.contains(key), read, Reply::Ranked)
}

/// The answer to [`Call::LatestIndexing`]: what `indexing` finds as of
/// the newest version the replica applied.
async fn latest_indexing(replica: &impl Replicated, indexing: &Indexing) -> Reply {
    let read = replica
        .read(|state| {
            let kv = state.kv();
            // The leader's clock, as for `Call::Latest`.
            let latest = kv.latest_by(Deadline::of(SystemTime::now()));
            Ok(Ok::<_, Unreadable>(indexing.read(&latest)?))
        })
        .await;
    let key = indexing.key();
    held(replica, |span| span.contains(key), read, Reply::Indexed)
}

/// The answer to [`Call::LatestNeighbors`]: what `neighbors` finds in
/// the graph as of the newest command the replica applied, if the shard
/// still holds the vertex's partition afterwards.
async fn latest_neighbors(replica: &impl Replicated, neighbors: &Neighbors) -> Reply {
    match replica.read(|state| neighbors.read(state.graph())).await {
        Ok(found) => {
            let shard = replica.shard();
            if holds_partition(shard.keys(), neighbors.vgp()) {
                Reply::Neighbors(found)
            } else {
                Reply::Misrouted(shard)
            }
        }
        Err(error) => failed(error),
    }
}

/// The reply to a read that came out as `read`, if the shard still
/// `holds` what it read.
fn held<R: Replicated, T>(
    replica: &R,
    holds: impl FnOnce(&Spans) -> bool,
    read: oleaph_consensus::Result<Unread<T, R>>,
    reply: impl FnOnce(T) -> Reply,
) -> Reply {
    let read = read
        .and_then(|read| read.map_err(|error| oleaph_consensus::Error::Failed(Box::new(error))));
    match read {
        Ok(Ok(value)) => {
            let shard = replica.shard();
            if holds(shard.keys()) {
                reply(value)
            } else {
                Reply::Misrouted(shard)
            }
        }
        Ok(Err(unreadable)) => Reply::Refused(Abort::Unreadable(unreadable)),
        Err(error) => failed(error),
    }
}

/// What a read of a replica's state comes to: `T`, unless the state
/// cannot read the version asked for, or its medium fails.
type Unread<T, R> = Result<Result<T, Unreadable>, <<R as Replicated>::Medium as Keys>::Error>;

/// The digests of the parcels `kv` holds of `span` now, cut by
/// [`Cut::DEFAULT`]: the first [`MAX_DIGESTS`].
fn digests<M: Medium>(
    kv: &KvStateOn<M>,
    span: Span,
) -> Result<Result<Vec<ParcelDigest>, Unreadable>, M::Error> {
    let mut export = Export::new(span, kv.version(), Cut::DEFAULT);
    let mut digests = Vec::new();
    for _ in 0..MAX_DIGESTS {
        let parcel = match export.next_parcel(kv)? {
            Ok(Some(parcel)) => parcel,
            Ok(None) => break,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        // A parcel too large to digest is one the client stages.
        if let Ok(digest) = parcel.digest() {
            digests.push(digest);
        }
    }
    Ok(Ok(digests))
}

/// The keys of `span` as range bounds.
pub(crate) const fn bounds(span: &Span) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(end.as_slice()),
        End::Unbounded | _ => Bound::Unbounded,
    };
    (Bound::Included(span.start()), end)
}

/// The reply for a call that failed with `error`.
fn failed(error: oleaph_consensus::Error) -> Reply {
    match error {
        // A lost write never took effect: the caller sends it again to the
        // leader, as to any that did not take it.
        oleaph_consensus::Error::NotLeader { leader }
        | oleaph_consensus::Error::Lost { leader } => Reply::NotLeader(leader),
        oleaph_consensus::Error::Discarded { leader } => Reply::Discarded(leader),
        oleaph_consensus::Error::Misrouted { shard } => Reply::Misrouted(*shard),
        other @ (oleaph_consensus::Error::Storage(_) | oleaph_consensus::Error::Failed(_) | _) => {
            Reply::Failed(other.to_string())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
