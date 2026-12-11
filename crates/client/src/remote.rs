//! What a client asks a node, how both are encoded, and how a node answers
//! from its replica of a shard.
//!
//! ```text
//! request = 1 map | 2 shard u64 call
//! call    = 1 begin | 2 get version bytes(key) | 3 scan version span
//!         | 4 propose bytes(command) | 5 submit bytes(order)
//!         | 6 status id[32] u64(expiry) | 7 certified call | 8 vouchers
//!         | 9 txn u128(id) | 10 grounded bytes(command) count u32 bytes(proof)*
//!         | 11 listed count u32 span* | 12 successions u64(epoch) | 13 divided
//!         | 14 parcel version span | 15 digests span
//! reply   = 1 map registry count u32 (node u64 peer)*
//!         | 2 begun shard version | 3 value option(bytes)
//!         | 4 entries count u32 (bytes bytes)* | 5 applied outcome
//!         | 6 not-leader option(u64) | 7 discarded option(u64)
//!         | 8 misrouted shard | 9 refused abort | 10 no-replica
//!         | 11 failed bytes(utf-8) | 12 status status
//!         | 13 certified bytes(certified) | 14 uncertified
//!         | 15 vouchers bytes(vouchers) | 16 listed bytes | 17 successions bytes
//!         | 18 divided bytes | 19 parcel option(parcel)
//!         | 20 digests count u32 digest[32]*
//! status  = 0 applied outcome | 1 misrouted shard | 2 unapplied
//!         | 3 forbidden | 4 pending | 5 expired | 6 forgotten | 7 ungrounded
//! option(x) = 0 | 1 x
//! ```
//!
//! An `order` is an ingress its sender signed, as a Byzantine fault
//! tolerant shard's ledger reads it, and `id` and `expiry` name one. A
//! `certified` call is a begin, get, scan, status or txn. A `proof` is a
//! `certified` reply's bytes. The `certified` and
//! `vouchers` a reply carries are as `oleaph_bft`'s `Certified` and
//! `Vouchers` encode them.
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
use std::time::SystemTime;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{Accepted, FastId, GivenUp, NodeId, Peer, Replicated, Wait, Witnessed};
use oleaph_meta::Registry;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{
    Abort, Command, Cut, Deadline, End, Export, KeyValue, Keys, KvStateOn, MAX_PARTS, Medium,
    Outcome, Parcel, ParcelDigest, Span, TxnId, Unreadable, Version, WriteBatch,
};

const MAP: u8 = 1;
const SHARD: u8 = 2;

const BEGIN: u8 = 1;
const GET: u8 = 2;
const SCAN: u8 = 3;
const PROPOSE: u8 = 4;
const SUBMIT: u8 = 5;
const STATUS: u8 = 6;
const CERTIFY: u8 = 7;
const VOUCHERS: u8 = 8;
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
const VOUCHED: u8 = 15;
const LISTED: u8 = 16;
const SUCCEEDED: u8 = 17;
const DIVIDED: u8 = 18;
const PARCELED: u8 = 19;
const DIGESTED: u8 = 20;
const VALUES: u8 = 21;
const APPENDED: u8 = 22;
const WITNESSED: u8 = 23;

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
    /// A read or a status, as one member of a Byzantine fault tolerant
    /// shard answers it with a proof that its committee vouches for.
    Certified(Box<Self>),
    /// Who vouches for a Byzantine fault tolerant shard's state now.
    Vouchers,
    /// Where a transaction across shards stands, which only a Byzantine
    /// fault tolerant shard's member answers, with a proof: a
    /// [`Reply::Certified`] of it.
    Txn(TxnId),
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
    /// The answer to [`Call::Latest`].
    Values(Vec<Option<Vec<u8>>>),
    /// The answer to [`Call::Scan`].
    Entries(Vec<KeyValue>),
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
    /// The answer to [`Call::Certified`]: a proof, and its certificate.
    Certified(Vec<u8>),
    /// The member cannot prove its state yet: not enough members attested
    /// it.
    Uncertified,
    /// The answer to [`Call::Vouchers`].
    Vouchers(Vec<u8>),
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
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(request)
    }
}

impl Call {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Begin => out.push(BEGIN),
            Self::Get { at, key } => {
                out.push(GET);
                out.extend_from_slice(&at.get().to_le_bytes());
                put_bytes(out, key)?;
            }
            Self::Latest(keys) => {
                out.push(LATEST);
                put_count(out, keys.len())?;
                keys.iter().try_for_each(|key| put_bytes(out, key))?;
            }
            Self::Scan { at, span } => {
                out.push(SCAN);
                out.extend_from_slice(&at.get().to_le_bytes());
                span.encode(out)?;
            }
            Self::Propose(command) => {
                out.push(PROPOSE);
                let encoded = command.clone().encode().map_err(io::Error::other)?;
                put_bytes(out, encoded.payload())?;
            }
            Self::Submit(order) => {
                out.push(SUBMIT);
                put_bytes(out, order)?;
            }
            Self::Status { ingress, expiry } => {
                out.push(STATUS);
                out.extend_from_slice(ingress);
                out.extend_from_slice(&expiry.to_le_bytes());
            }
            Self::Certified(call) => {
                out.push(CERTIFY);
                call.encode(out)?;
            }
            Self::Vouchers => out.push(VOUCHERS),
            Self::Txn(id) => {
                out.push(TXN);
                out.extend_from_slice(&id.get().to_le_bytes());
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
            Self::Parcel { at, span } => {
                out.push(PARCEL);
                out.extend_from_slice(&at.get().to_le_bytes());
                span.encode(out)?;
            }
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
        matches!(
            self,
            Self::Begin | Self::Get { .. } | Self::Scan { .. } | Self::Status { .. } | Self::Txn(_)
        )
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            BEGIN => Ok(Self::Begin),
            GET => Ok(Self::Get {
                at: Version::new(reader.read()?),
                key: reader.bytes()?.to_vec(),
            }),
            LATEST => {
                let count = reader.read::<u32>()?;
                if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
                    return Err(DecodeError::Invalid);
                }
                let mut keys = Vec::new();
                for _ in 0..count {
                    keys.push(reader.bytes()?.to_vec());
                }
                Ok(Self::Latest(keys))
            }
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
            // One level deep: what is certified is a read or a status.
            CERTIFY => {
                let call = Self::decode(reader)?;
                if call.is_provable() {
                    Ok(Self::Certified(Box::new(call)))
                } else {
                    Err(DecodeError::Invalid)
                }
            }
            VOUCHERS => Ok(Self::Vouchers),
            TXN => Ok(Self::Txn(TxnId::new(reader.read()?))),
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
            LIST => {
                let count = reader.read::<u32>()?;
                if usize::try_from(count).map_or(true, |count| count > MAX_SPANS) {
                    return Err(DecodeError::Invalid);
                }
                let mut spans = Vec::new();
                for _ in 0..count {
                    spans.push(Span::decode(reader)?);
                }
                Ok(Self::Listed(spans))
            }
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
            | Self::Values(_)
            | Self::Entries(_)
            | Self::Parcel(_)
            | Self::Digests(_)
            | Self::Applied(_)
            | Self::Misrouted(_)
            | Self::Refused(_)
            | Self::Failed(_)
            | Self::Status(_)
            | Self::Certified(_)
            | Self::Uncertified
            | Self::Vouchers(_)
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
            Self::Values(values) => {
                out.push(VALUES);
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
            Self::Failed(reason) => {
                out.push(FAILED);
                put_bytes(&mut out, reason.as_bytes())?;
            }
            Self::Status(status) => {
                out.push(STATUSED);
                status.encode(&mut out)?;
            }
            Self::Certified(certified) => {
                out.push(CERTIFIED);
                put_bytes(&mut out, certified)?;
            }
            Self::Uncertified => out.push(UNCERTIFIED),
            Self::Vouchers(vouchers) => {
                out.push(VOUCHED);
                put_bytes(&mut out, vouchers)?;
            }
            Self::Listed(listed) => {
                out.push(LISTED);
                put_bytes(&mut out, listed)?;
            }
            Self::Successions(successions) => {
                out.push(SUCCEEDED);
                put_bytes(&mut out, successions)?;
            }
            Self::Divided(divided) => {
                out.push(DIVIDED);
                put_bytes(&mut out, divided)?;
            }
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
                let mut values = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    values.push(read_value(&mut reader)?);
                }
                Self::Values(values)
            }
            ENTRIES => {
                let mut entries = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    entries.push((reader.bytes()?.to_vec(), reader.bytes()?.to_vec()));
                }
                Self::Entries(entries)
            }
            APPLIED => Self::Applied(Outcome::decode(&mut reader)?),
            NOT_LEADER => Self::NotLeader(read_node(&mut reader)?),
            DISCARDED => Self::Discarded(read_node(&mut reader)?),
            MISROUTED => Self::Misrouted(Shard::decode(&mut reader)?),
            REFUSED => Self::Refused(Abort::decode(&mut reader)?),
            NO_REPLICA => Self::NoReplica,
            FAILED => Self::Failed(
                String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)?,
            ),
            STATUSED => Self::Status(Status::decode(&mut reader)?),
            CERTIFIED => Self::Certified(reader.bytes()?.to_vec()),
            UNCERTIFIED => Self::Uncertified,
            VOUCHED => Self::Vouchers(reader.bytes()?.to_vec()),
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
        Call::Begin => match replica.read(KvStateOn::version).await {
            Ok(at) => Reply::Begun {
                shard: replica.shard(),
                at,
            },
            Err(error) => failed(error),
        },
        Call::Get { at, key } => {
            let read = replica
                .read(|kv| {
                    Ok(match kv.view(at) {
                        Ok(view) => Ok(view.get(&key)?.as_deref().map(<[u8]>::to_vec)),
                        Err(unreadable) => Err(unreadable),
                    })
                })
                .await;
            held(replica, |span| span.contains(&key), read, Reply::Value)
        }
        Call::Latest(keys) => {
            let read = replica
                .read(|kv| {
                    // The leader's clock: nothing applied since the newest
                    // version, so the read may judge deadlines by it.
                    let latest = kv.latest_by(Deadline::of(SystemTime::now()));
                    let values = keys
                        .iter()
                        .map(|key| Ok(latest.get(key)?.as_deref().map(<[u8]>::to_vec)))
                        .collect::<Result<_, _>>()?;
                    Ok(Ok::<_, Unreadable>(values))
                })
                .await;
            let holds = |span: &Span| keys.iter().all(|key| span.contains(key));
            held(replica, holds, read, Reply::Values)
        }
        Call::Scan { at, span } => {
            let (start, end) = bounds(&span);
            let read = replica
                .read(|kv| {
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
            let read = replica.read(|kv| export.next_parcel(kv)).await;
            held(replica, |held| held.holds(start, end), read, Reply::Parcel)
        }
        Call::Digests(span) => {
            let (start, end) = bounds(&span);
            let read = replica.read(|kv| digests(kv, span.clone())).await;
            held(replica, |held| held.holds(start, end), read, Reply::Digests)
        }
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
        Call::Submit(_) | Call::Status { .. } => {
            Reply::Failed("only a Byzantine fault tolerant shard takes signed ingress".to_owned())
        }
        Call::Certified(_)
        | Call::Vouchers
        | Call::Txn(_)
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

/// The reply to a read that came out as `read`, if the shard still
/// `holds` what it read.
fn held<R: Replicated, T>(
    replica: &R,
    holds: impl FnOnce(&Span) -> bool,
    read: oleaph_consensus::Result<Unread<T, R>>,
    reply: impl FnOnce(T) -> Reply,
) -> Reply {
    let read = read
        .and_then(|read| read.map_err(|error| oleaph_consensus::Error::Failed(Box::new(error))));
    match read {
        Ok(Ok(value)) => {
            let shard = replica.shard();
            if holds(shard.span()) {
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
mod tests {
    use oleaph_storage::Sure as _;
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::{Ipv4Addr, SocketAddr};
    use std::ops::Bound;

    use futures_util::FutureExt as _;
    use oleaph_consensus::{
        Accepted, Duty, FastId, GivenUp, Members, NodeId, Peer, Reads, Replicated, Route,
        Transaction, Wait, Witnessed,
    };
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_meta::Registry;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{
        Abort, Command, End, KeyValue, KvState, Outcome, ParcelDigest, Span, Unreadable, Version,
        WriteBatch,
    };
    use proptest::prelude::*;
    use std::sync::Mutex;

    #[cfg(feature = "bft")]
    use super::STATUSED;
    use super::{Call, Reply, Request, Status, answer};
    use super::{DIGESTED, MAX_DIGESTS};

    /// A replica of the keys before `m`, led by node 1 or not.
    #[derive(Debug)]
    struct Fake {
        state: Mutex<KvState>,
        route: Route,
    }

    /// No transactions: a client builds its own.
    #[derive(Debug)]
    struct None_;

    impl Transaction for None_ {
        fn get(&mut self, _key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn range(
            &mut self,
            _start: Bound<&[u8]>,
            _end: Bound<&[u8]>,
        ) -> oleaph_consensus::Result<Vec<KeyValue>> {
            Ok(Vec::new())
        }

        fn put(&mut self, _key: impl Into<Vec<u8>>, _value: impl Into<Vec<u8>>) {}

        fn delete(&mut self, _key: impl Into<Vec<u8>>) {}

        async fn commit(self) -> oleaph_consensus::Result<Version> {
            Ok(Version::ZERO)
        }
    }

    fn left() -> Shard {
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        Shard::new(NamespaceId::DEFAULT, ShardId::new(5), span, Epoch::new(1))
    }

    impl Fake {
        fn new(route: Route) -> Self {
            Self {
                state: Mutex::new(KvState::default()),
                route,
            }
        }

        fn leads(&self) -> oleaph_consensus::Result<()> {
            match self.route {
                Route::Here => Ok(()),
                Route::Leader(leader) => Err(oleaph_consensus::Error::NotLeader {
                    leader: Some(leader),
                }),
                Route::Unknown | _ => Err(oleaph_consensus::Error::NotLeader { leader: None }),
            }
        }
    }

    impl Replicated for Fake {
        type Medium = oleaph_storage::Memory;
        type Txn<'replica> = None_;

        fn node(&self) -> NodeId {
            NodeId::new(1)
        }

        fn shard(&self) -> Shard {
            left()
        }

        const READS: Reads = Reads::Linearizable;

        fn route(&self) -> Route {
            self.route
        }

        fn duty(&self) -> Duty {
            Duty::Others
        }

        fn members(&self) -> Members {
            Members::new(BTreeSet::default(), BTreeMap::new(), 0)
        }

        async fn begin(&self) -> oleaph_consensus::Result<None_> {
            Ok(None_)
        }

        async fn read<R: Send>(
            &self,
            read: impl FnOnce(&KvState) -> R + Send,
        ) -> oleaph_consensus::Result<R> {
            self.leads()?;
            Ok(read(&self.state.lock().unwrap()))
        }

        async fn propose(&self, command: Command) -> oleaph_consensus::Result<Outcome> {
            self.leads()?;
            if !command.fits(left().namespace(), left().span()) {
                return Err(oleaph_consensus::Error::Misrouted {
                    shard: Box::new(left()),
                });
            }
            let mut state = self.state.lock().unwrap();
            let next = Version::new(state.version().get().checked_add(1).unwrap());
            Ok(state.apply(next, command).sure())
        }

        /// Appended in term 1 at index 9 among nodes 1 to 3, if it may
        /// answer before it applied; applied otherwise.
        async fn accept(
            &self,
            _id: FastId,
            _given_up: GivenUp,
            batch: WriteBatch,
            wait: Wait,
        ) -> oleaph_consensus::Result<Accepted> {
            if wait == Wait::Appended {
                self.leads()?;
                return Ok(Accepted::Appended {
                    term: 1,
                    index: 9,
                    voters: (1..=3).map(NodeId::new).collect(),
                    needed: 3,
                });
            }
            Ok(Accepted::Applied(self.propose(Command::Kv(batch)).await?))
        }

        /// Recorded in the term of the write's gateway, by way of a test.
        async fn witness(
            &self,
            id: FastId,
            _batch: WriteBatch,
        ) -> oleaph_consensus::Result<Witnessed> {
            Ok(Witnessed::Recorded(id.gate()))
        }
    }

    fn put(key: &str, value: &str) -> Call {
        Call::Propose(Command::Kv(WriteBatch::new().put(key, value)))
    }

    fn ask(replica: &Fake, call: Call) -> Reply {
        answer(replica, call).now_or_never().unwrap()
    }

    #[test]
    fn a_leader_writes_and_reads_at_the_version_asked() {
        let replica = Fake::new(Route::Here);
        assert_eq!(
            ask(&replica, put("a", "1")),
            Reply::Applied(Outcome::Committed(Version::new(1))),
            "first write"
        );
        assert_eq!(
            ask(&replica, put("a", "2")),
            Reply::Applied(Outcome::Committed(Version::new(2))),
            "second write"
        );
        assert_eq!(
            ask(&replica, Call::Begin),
            Reply::Begun {
                shard: left(),
                at: Version::new(2)
            },
            "begin"
        );
        let get = |at| Call::Get {
            at: Version::new(at),
            key: b"a".to_vec(),
        };
        assert_eq!(
            ask(&replica, get(1)),
            Reply::Value(Some(b"1".to_vec())),
            "old"
        );
        assert_eq!(
            ask(&replica, get(2)),
            Reply::Value(Some(b"2".to_vec())),
            "new"
        );
        assert_eq!(
            ask(&replica, get(3)),
            Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
                at: Version::new(3),
                newest: Version::new(2)
            })),
            "not applied yet"
        );
        let scan = Call::Scan {
            at: Version::new(1),
            span: Span::new("", End::Before(b"b".to_vec())).unwrap(),
        };
        assert_eq!(
            ask(&replica, scan),
            Reply::Entries(vec![(b"a".to_vec(), b"1".to_vec())]),
            "scan"
        );
        let parcel = |start: &str| Call::Parcel {
            at: Version::new(1),
            span: Span::new(start, End::Before(b"b".to_vec())).unwrap(),
        };
        let Reply::Parcel(Some(first)) = ask(&replica, parcel("")) else {
            panic!("a parcel");
        };
        let entries: Vec<_> = first
            .entries()
            .map(|(key, stored)| (key, stored.value()))
            .collect();
        assert_eq!(entries, vec![(&b"a"[..], &b"1"[..])], "the value then");
        assert_eq!(
            ask(&replica, parcel("a\0")),
            Reply::Parcel(None),
            "none after"
        );
        let digests =
            |start: &str| Call::Digests(Span::new(start, End::Before(b"b".to_vec())).unwrap());
        let now = Call::Parcel {
            at: Version::new(2),
            span: Span::new("", End::Before(b"b".to_vec())).unwrap(),
        };
        let Reply::Parcel(Some(now)) = ask(&replica, now) else {
            panic!("the parcel now");
        };
        assert_ne!(now.digest().unwrap(), first.digest().unwrap(), "it changed");
        assert_eq!(
            ask(&replica, digests("")),
            Reply::Digests(vec![now.digest().unwrap()]),
            "the parcel's digest as it is now"
        );
        assert_eq!(
            ask(&replica, digests("a\0")),
            Reply::Digests(Vec::new()),
            "none after"
        );
    }

    #[test]
    fn what_the_shard_does_not_hold_is_misrouted() {
        let replica = Fake::new(Route::Here);
        let get = Call::Get {
            at: Version::ZERO,
            key: b"x".to_vec(),
        };
        assert_eq!(ask(&replica, get), Reply::Misrouted(left()), "get");
        let scan = Call::Scan {
            at: Version::ZERO,
            span: Span::FULL,
        };
        assert_eq!(ask(&replica, scan), Reply::Misrouted(left()), "scan");
        let parcel = Call::Parcel {
            at: Version::ZERO,
            span: Span::FULL,
        };
        assert_eq!(ask(&replica, parcel), Reply::Misrouted(left()), "parcel");
        let digests = Call::Digests(Span::FULL);
        assert_eq!(ask(&replica, digests), Reply::Misrouted(left()), "digests");
        assert_eq!(
            ask(&replica, put("x", "1")),
            Reply::Misrouted(left()),
            "write"
        );
    }

    #[test]
    fn a_write_on_the_fast_path_is_appended_applied_or_witnessed() {
        let replica = Fake::new(Route::Here);
        let batch = WriteBatch::new().put("a", "1");
        let accept = |wait| Call::Accept {
            id: FastId::new(7, 1),
            given_up: GivenUp::default(),
            batch: batch.clone(),
            wait,
        };
        assert_eq!(
            ask(&replica, accept(Wait::Appended)),
            Reply::Appended {
                term: 1,
                index: 9,
                voters: (1..=3).map(NodeId::new).collect(),
                needed: 3,
            },
            "appended"
        );
        assert_eq!(
            ask(&replica, accept(Wait::Applied)),
            Reply::Applied(Outcome::Committed(Version::new(1))),
            "applied"
        );
        let witness = Call::Witness {
            id: FastId::new(4, 1),
            batch: batch.clone(),
        };
        assert_eq!(
            ask(&replica, witness),
            Reply::Witnessed(Witnessed::Recorded(4)),
            "witnessed"
        );
        let follower = Fake::new(Route::Leader(NodeId::new(2)));
        assert_eq!(
            ask(&follower, accept(Wait::Appended)),
            Reply::NotLeader(Some(NodeId::new(2))),
            "a follower names the leader"
        );
        let elsewhere = Call::Accept {
            id: FastId::new(7, 3),
            given_up: GivenUp::default(),
            batch: WriteBatch::new().put("x", "1"),
            wait: Wait::Applied,
        };
        assert_eq!(
            ask(&replica, elsewhere),
            Reply::Misrouted(left()),
            "misrouted"
        );
    }

    #[test]
    fn a_follower_names_the_leader() {
        let replica = Fake::new(Route::Leader(NodeId::new(2)));
        for call in [Call::Begin, put("a", "1")] {
            assert_eq!(
                ask(&replica, call),
                Reply::NotLeader(Some(NodeId::new(2))),
                "not leader"
            );
        }
    }

    fn peer(seed: u8) -> Peer {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [seed; 32]).verifying_key();
        Peer::new(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000), key)
    }

    fn bytes() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(any::<u8>(), 0..6)
    }

    fn call() -> impl Strategy<Value = Call> {
        let read = prop_oneof![
            Just(Call::Begin),
            (any::<u64>(), bytes()).prop_map(|(at, key)| Call::Get {
                at: Version::new(at),
                key
            }),
            (any::<[u8; 32]>(), any::<u64>())
                .prop_map(|(ingress, expiry)| Call::Status { ingress, expiry }),
            any::<u128>().prop_map(|id| Call::Txn(oleaph_storage::TxnId::new(id))),
        ];
        prop_oneof![
            any::<u128>().prop_map(|id| Call::Txn(oleaph_storage::TxnId::new(id))),
            (bytes(), proptest::collection::vec(bytes(), 0..3)).prop_map(|(key, proofs)| {
                let command = Command::Kv(WriteBatch::new().delete(key));
                Call::Grounded(Box::new(command), proofs)
            }),
            read.prop_map(|call| Call::Certified(Box::new(call))),
            Just(Call::Vouchers),
            Just(Call::Begin),
            (any::<u64>(), bytes()).prop_map(|(at, key)| Call::Get {
                at: Version::new(at),
                key
            }),
            proptest::collection::vec(bytes(), 0..4).prop_map(Call::Latest),
            any::<u64>().prop_map(|at| Call::Scan {
                at: Version::new(at),
                span: left().span().clone()
            }),
            (bytes(), bytes()).prop_map(|(key, value)| {
                Call::Propose(Command::Kv(WriteBatch::new().put(key, value)))
            }),
            bytes().prop_map(Call::Submit),
            (any::<[u8; 32]>(), any::<u64>())
                .prop_map(|(ingress, expiry)| Call::Status { ingress, expiry }),
            (0..=super::MAX_SPANS).prop_map(|count| Call::Listed(vec![Span::FULL; count])),
            any::<u64>().prop_map(Call::Successions),
            Just(Call::Divided),
            any::<u64>().prop_map(|at| Call::Parcel {
                at: Version::new(at),
                span: left().span().clone()
            }),
            Just(Call::Digests(left().span().clone())),
            (
                any::<(u64, u64)>(),
                proptest::collection::vec(any::<u64>(), 0..3),
                bytes(),
                bytes(),
                any::<bool>()
            )
                .prop_map(|((gate, seq), given_up, key, value, early)| Call::Accept {
                    id: FastId::new(gate, seq),
                    given_up: given_up.into_iter().collect::<GivenUp>(),
                    batch: WriteBatch::new().put(key, value),
                    wait: if early { Wait::Appended } else { Wait::Applied },
                }),
            (any::<(u64, u64)>(), bytes()).prop_map(|((gate, seq), key)| Call::Witness {
                id: FastId::new(gate, seq),
                batch: WriteBatch::new().delete(key),
            }),
        ]
    }

    /// A parcel of `entries`, cut from a state that holds them.
    fn parcel_of(entries: &[(Vec<u8>, Vec<u8>)]) -> Option<oleaph_storage::Parcel> {
        let mut state = KvState::default();
        let batch = entries
            .iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key.clone(), value.clone())
            });
        let _written = state.apply(Version::new(1), Command::Kv(batch)).sure();
        let mut export =
            oleaph_storage::Export::new(Span::FULL, Version::new(1), oleaph_storage::Cut::DEFAULT);
        export.next_parcel(&state).sure().unwrap()
    }

    fn reply() -> impl Strategy<Value = Reply> {
        let node = proptest::option::of(any::<u64>().prop_map(NodeId::new));
        prop_oneof![
            any::<u8>().prop_map(|seed| Reply::Map {
                registry: Registry::read(&KvState::default()).unwrap(),
                peers: BTreeMap::from([(NodeId::new(1), peer(seed))]),
            }),
            any::<u64>().prop_map(|at| Reply::Begun {
                shard: left(),
                at: Version::new(at)
            }),
            proptest::option::of(bytes()).prop_map(Reply::Value),
            proptest::collection::vec((bytes(), bytes()), 0..3).prop_map(Reply::Entries),
            any::<u64>().prop_map(|at| Reply::Applied(Outcome::Prepared(Version::new(at)))),
            node.clone().prop_map(Reply::NotLeader),
            node.prop_map(Reply::Discarded),
            Just(Reply::Misrouted(left())),
            any::<u128>()
                .prop_map(|id| Reply::Refused(Abort::RolledBack(oleaph_storage::TxnId::new(id)))),
            Just(Reply::NoReplica),
            ".{0,8}".prop_map(Reply::Failed),
            status().prop_map(Reply::Status),
            bytes().prop_map(Reply::Certified),
            Just(Reply::Uncertified),
            bytes().prop_map(Reply::Vouchers),
            bytes().prop_map(Reply::Listed),
            bytes().prop_map(Reply::Successions),
            bytes().prop_map(Reply::Divided),
            proptest::collection::vec((bytes(), bytes()), 0..3)
                .prop_map(|entries| Reply::Parcel(parcel_of(&entries))),
            proptest::collection::vec(any::<[u8; 32]>(), 0..3).prop_map(|digests| {
                Reply::Digests(digests.into_iter().map(ParcelDigest::new).collect())
            }),
            (
                any::<(u64, u64)>(),
                proptest::collection::btree_set(any::<u64>(), 1..4),
                any::<prop::sample::Index>()
            )
                .prop_map(|((term, index), voters, needed)| Reply::Appended {
                    term,
                    index,
                    needed: needed.index(voters.len()).checked_add(1).unwrap(),
                    voters: voters.into_iter().map(NodeId::new).collect(),
                }),
            proptest::option::of(any::<u64>()).prop_map(|term| {
                Reply::Witnessed(term.map_or(Witnessed::Declined, Witnessed::Recorded))
            }),
        ]
    }

    fn status() -> impl Strategy<Value = Status> {
        prop_oneof![
            any::<u64>().prop_map(|at| Status::Applied(Outcome::Committed(Version::new(at)))),
            Just(Status::Misrouted(left())),
            Just(Status::Unapplied),
            Just(Status::Forbidden),
            Just(Status::Pending),
            Just(Status::Expired),
            Just(Status::Forgotten),
            Just(Status::Ungrounded),
        ]
    }

    #[cfg(feature = "bft")]
    #[test]
    fn what_became_of_a_step_of_an_import_reads_back() {
        use oleaph_bft::Unimported;
        let imported = Reply::Status(Status::Imported);
        assert_eq!(imported.encode().unwrap(), [STATUSED, 8], "imported");
        let missing = Reply::Status(Status::Unimported(Unimported::Missing(3)));
        assert_eq!(
            missing.encode().unwrap(),
            [STATUSED, 9, 7, 3, 0, 0, 0, 0, 0, 0, 0],
            "three parcels missing"
        );
        let drafted = Reply::Status(Status::Drafted(oleaph_storage::PartDigest::new([4; 32])));
        let mut expected = vec![STATUSED, 10];
        expected.extend([4; 32]);
        assert_eq!(drafted.encode().unwrap(), expected, "drafted");
        for reply in [
            imported,
            missing,
            drafted,
            Reply::Status(Status::Unimported(Unimported::Unfed)),
        ] {
            let bytes = reply.encode().unwrap();
            assert_eq!(Reply::decode(&bytes).unwrap(), reply, "{reply:?}");
        }
        assert_eq!(
            Reply::decode(&[STATUSED, 9, 99]),
            Err(oleaph_codec::DecodeError::Tag(99)),
            "an unknown reason"
        );
    }

    #[test]
    fn a_reply_lists_at_most_so_many_digests() {
        let digest = ParcelDigest::new([7; 32]);
        let most = Reply::Digests(vec![digest; MAX_DIGESTS]);
        let mut bytes = most.encode().unwrap();
        assert_eq!(bytes.get(..5), Some(&[DIGESTED, 0, 4, 0, 0][..]), "a count");
        assert_eq!(Reply::decode(&bytes), Ok(most), "as many as may be");
        drop(bytes.splice(1..5, 1025_u32.to_le_bytes()));
        bytes.extend([7; 32]);
        assert_eq!(
            Reply::decode(&bytes),
            Err(oleaph_codec::DecodeError::Invalid),
            "one too many"
        );
    }

    #[test]
    fn an_answer_that_a_write_was_appended_names_each_voter_once_and_so_many() {
        let appended = |voters: std::ops::Range<u64>| Reply::Appended {
            term: 1,
            index: 2,
            voters: voters.map(NodeId::new).collect(),
            needed: 1,
        };
        let most = appended(0..256);
        let bytes = most.encode().unwrap();
        assert_eq!(Reply::decode(&bytes), Ok(most), "as many as may be");
        let over = appended(0..257).encode().unwrap();
        assert_eq!(
            Reply::decode(&over),
            Err(oleaph_codec::DecodeError::Invalid),
            "one too many"
        );
        let mut twice = appended(0..2).encode().unwrap();
        let last = twice.len().checked_sub(12).unwrap();
        drop(twice.splice(last..last.checked_add(8).unwrap(), 0_u64.to_le_bytes()));
        assert_eq!(
            Reply::decode(&twice),
            Err(oleaph_codec::DecodeError::Invalid),
            "a voter named twice"
        );
        let needing = |count: u32| {
            let mut encoded = appended(0..3).encode().unwrap();
            let at = encoded.len().checked_sub(4).unwrap();
            drop(encoded.splice(at.., count.to_le_bytes()));
            Reply::decode(&encoded)
        };
        let every = Reply::Appended {
            term: 1,
            index: 2,
            voters: (0..3).map(NodeId::new).collect(),
            needed: 3,
        };
        assert_eq!(needing(3), Ok(every), "every voter's record");
        let invalid = Err(oleaph_codec::DecodeError::Invalid);
        assert_eq!(needing(4), invalid, "more records than voters");
        assert_eq!(needing(0), invalid, "none");
    }

    /// Asserts that a request holding `most` of something decodes, and one
    /// holding one more does not.
    fn holds_at_most(request: impl Fn(usize) -> Request, most: usize) {
        let at_most = request(most);
        let decoded = Request::decode(&at_most.encode().unwrap());
        assert_eq!(decoded, Ok(at_most), "as many as may be");
        let more = Request::decode(&request(most.checked_add(1).unwrap()).encode().unwrap());
        assert_eq!(
            more,
            Err(oleaph_codec::DecodeError::Invalid),
            "one too many"
        );
    }

    #[test]
    fn a_write_names_at_most_so_many_given_up_on() {
        let accept = |count: usize| {
            let count = u64::try_from(count).unwrap();
            let call = Call::Accept {
                id: FastId::new(1, count.checked_add(1).unwrap()),
                given_up: (1..=count).collect::<GivenUp>(),
                batch: WriteBatch::new().put("a", "1"),
                wait: Wait::Appended,
            };
            Request::Shard(ShardId::new(1), call)
        };
        holds_at_most(accept, usize::try_from(super::MOST_GIVEN_UP).unwrap());
    }

    #[test]
    fn a_call_reads_at_most_so_many_latest_keys() {
        let latest = |count| Call::Latest(vec![b"k".to_vec(); count]);
        holds_at_most(
            |count| Request::Shard(ShardId::new(1), latest(count)),
            super::MOST_LATEST,
        );
    }

    #[test]
    fn a_listed_call_names_as_many_spans_as_a_listing_holds_proofs() {
        let listed = |count| Call::Listed(vec![Span::FULL; count]);
        holds_at_most(|count| Request::Shard(ShardId::new(3), listed(count)), 16);
    }

    #[test]
    fn a_grounded_call_holds_as_many_proofs_as_an_outline_has_parts() {
        let grounded = |count| {
            let command = Command::Kv(WriteBatch::new().put("k", "v"));
            let call = Call::Grounded(Box::new(command), vec![vec![7]; count]);
            Request::Shard(ShardId::new(3), call)
        };
        holds_at_most(grounded, oleaph_storage::MAX_PARTS);
    }

    #[test]
    fn requests_have_a_fixed_encoding() {
        assert_eq!(Request::Map.encode().unwrap(), [1], "map");
        let begin = Request::Shard(ShardId::new(3), Call::Begin);
        assert_eq!(
            begin.encode().unwrap(),
            [2, 3, 0, 0, 0, 0, 0, 0, 0, 1],
            "begin on shard 3"
        );
        assert_eq!(Reply::NoReplica.encode().unwrap(), [10], "no replica");
        assert_eq!(
            Reply::NotLeader(None).encode().unwrap(),
            [6, 0],
            "no leader known"
        );
    }

    #[test]
    fn only_a_read_or_a_status_is_certified() {
        let certified =
            |call: Call| Request::Shard(ShardId::new(3), Call::Certified(Box::new(call)));
        let scan = Call::Scan {
            at: Version::new(1),
            span: Span::FULL,
        };
        for call in [Call::Begin, scan] {
            assert!(call.is_provable(), "{call:?}");
            let request = certified(call);
            assert_eq!(
                Request::decode(&request.encode().unwrap()),
                Ok(request),
                "provable"
            );
        }
        for call in [
            Call::Submit(vec![1]),
            Call::Vouchers,
            Call::Grounded(
                Box::new(Command::Kv(WriteBatch::new().put("k", "v"))),
                Vec::new(),
            ),
            Call::Certified(Box::new(Call::Begin)),
            Call::Propose(Command::Kv(WriteBatch::new().put("k", "v"))),
        ] {
            assert!(!call.is_provable(), "{call:?}");
            let bytes = certified(call.clone()).encode().unwrap();
            assert_eq!(
                Request::decode(&bytes),
                Err(oleaph_codec::DecodeError::Invalid),
                "{call:?}"
            );
        }
    }

    #[test]
    fn a_crash_fault_tolerant_shard_takes_a_grounded_command_alone() {
        let replica = Fake::new(Route::Here);
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let grounded = Call::Grounded(Box::new(command.clone()), vec![vec![1]]);
        assert_eq!(
            ask(&replica, grounded),
            ask(&Fake::new(Route::Here), Call::Propose(command)),
            "as proposed"
        );
        assert!(
            matches!(
                ask(&replica, Call::Txn(oleaph_storage::TxnId::new(1))),
                Reply::Failed(_)
            ),
            "proves nothing"
        );
    }

    proptest! {
        #[test]
        fn requests_roundtrip(shard in any::<u64>(), call in call()) {
            let request = Request::Shard(ShardId::new(shard), call);
            prop_assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
        }

        #[test]
        fn replies_roundtrip(reply in reply()) {
            prop_assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            drop(Request::decode(&bytes));
            drop(Reply::decode(&bytes));
        }
    }
}
