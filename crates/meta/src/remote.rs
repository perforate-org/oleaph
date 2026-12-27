//! The meta shard asked from any node: the calls a node sends the meta
//! shard's leader, their encoding, how the leader answers them, and how a
//! node finds the leader.
//!
//! A node that does not lead the meta shard cannot run [`allocate`],
//! [`report`] or [`registry`] on its own replica. [`Meta`] runs them on
//! whichever node leads: on this node's replica when it leads, and
//! otherwise as a [`Call`] sent through an [`Ask`], which the leader
//! answers with [`answer`]. A follower that is asked names the leader it
//! knows of, and the call follows it.
//!
//! ```text
//! call   = 1 allocate | 2 report bytes(placement) | 3 registry
//!        | 4 create bytes(name) membership u64 nodes
//!        | 5 charter bytes(name) namespace u32 shard u64 nodes
//!        | 6 mix bytes(name) bytes(name) | 7 keep bytes(name) durability
//!        | 8 operate handover | 9 order order | 10 moves
//!        | 11 advance serial u64 stage | 12 note serial u64 flushed
//!        | 13 protect bytes(name) protection | 14 announce announcement
//!        | 19 deliver bytes(name) consignment
//!        | 20 part bytes(name) digest[32]
//!        | 15 install bytes(name) install | 16 spend spending
//!        | 17 control bytes(name) bytes(controllers)
//!        | 18 controllers bytes(name)
//! answer = 1 allocated u64 | 2 reported u8 | 3 registry registry
//!        | 4 not-leader option(u64) | 5 failed bytes(utf-8)
//!        | 6 created created | 7 mixing mixing | 8 keeping keeping
//!        | 9 operating operating | 10 ordered ordered | 11 moves moves
//!        | 12 advanced advanced | 13 noted noted | 14 protecting protecting
//!        | 15 installing installing | 16 controlling controlling
//!        | 17 parted option(bytes(part))
//! nodes    = count u32 u64*, strictly ascending
//! reported = 1 recorded | 2 stale
//! created  = 1 founded shard | 2 taken bytes(namespace) | 3 spent
//! mixing   = 1 allowed low u32 high u32 | 2 alike | 3 unknown bytes(name)
//! keeping  = 1 kept bytes(namespace) durability | 2 unkept bytes(namespace)
//!          | 3 unknown bytes(name)
//! durability = 0 sync | 1 interval millis u64
//! protecting = 1 protected bytes(namespace) protection
//!            | 2 unprotected bytes(namespace) | 3 unknown bytes(name)
//! protection = 0 checksum | 1 signature
//! installing = 1 installed bytes(namespace)
//!            | 7 lacking count u32 lacked*
//!            | 2 uninstalled bytes(namespace) | 3 unknown bytes(name)
//!            | 4 unadmitted bytes(namespace) unadmitted
//!            | 5 uncontrolled bytes(namespace) | 6 reserved bytes(namespace)
//! controlling = 1 controlled bytes(namespace) bytes(controllers)
//!             | 2 chartered bytes(namespace) | 3 unknown bytes(name)
//! operating  = 1 handed | 2 forged | 3 stale serial u64
//! ordered    = 1 recorded serial u64 | 2 forged | 3 stale next u64
//!            | 4 unoperated | 5 unknown bytes(name)
//!            | 6 unmovable bytes(namespace) | 7 unfit bytes(namespace)
//!            | 8 untrusting bytes(namespace) | 9 looped
//! stage      = 0 ordered | 1 moved landed u64 cleared u64 | 2 landed u64
//!            | 3 stopped
//! advanced   = 1 recorded | 2 unknown serial u64 | 3 settled stage
//! noted      = 1 recorded | 2 unknown serial u64 | 3 behind round u64
//! ```
//!
//! `placement`, `registry`, `shard`, `namespace`, `handover`, `order`,
//! `moves`, `flushed` and `announcement` are as [`Placement::encode`],
//! [`Registry::encode`], [`Shard::encode`], [`Namespace::encode`],
//! [`Handover::encode`], [`Order::encode`], [`Moves::encode`],
//! [`Flushed::encode`] and [`Announcement::encode`]
//! write them, `install` as [`Install::encode`] does and `spending` as
//! [`Spending::encode`] does; `controllers` are the text of
//! [`Controllers`]. An announce and a spend are answered as a
//! report is.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Peer, Replicated};
use oleaph_crypto::VerifyingKey;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Digest, Install, Lacked, Packed, Unadmitted};
use oleaph_wal::Protection;

use crate::apps::Installing;
use crate::apps::Spending;
use crate::apps::bodies::Consignment;
use crate::apps::controllers::{Controllers, Installer};
use crate::client::{
    Controlling, Created, Keeping, Mixing, Protecting, allocate, announce, charter, control,
    controllers, create, deliver, install_as, keep, mix, part, protect, registry, report, spend,
};
#[cfg(doc)]
use crate::moving::Flushed;
use crate::moving::operator::{Handover, Operating};
use crate::moving::{
    Advance, Advanced, Moves, Note, Noted, Order, Ordered, advance, moves, note, operate, order,
};
use crate::namespace::durability::Durability;
use crate::namespace::mix::Mix;
use crate::namespace::signing;
use crate::namespace::{Namespace, NamespaceName};
use crate::nodes::announcement::Announcement;
use crate::nodes::placement::{Placement, Reported};
use crate::registry::Registry;
use crate::{MetaError, Result};

const ALLOCATE: u8 = 1;
const REPORT: u8 = 2;
const REGISTRY: u8 = 3;
const CREATE: u8 = 4;
const CHARTER: u8 = 5;
const MIX: u8 = 6;
const KEEP: u8 = 7;
const OPERATE: u8 = 8;
const ORDER: u8 = 9;
const MOVES: u8 = 10;
const ADVANCE: u8 = 11;
const NOTE: u8 = 12;
const PROTECT: u8 = 13;
const ANNOUNCE: u8 = 14;
const INSTALL: u8 = 15;
const SPEND: u8 = 16;
const CONTROL: u8 = 17;
const CONTROLLERS: u8 = 18;
const DELIVER: u8 = 19;
const PART: u8 = 20;

const ALLOCATED: u8 = 1;
const REPORTED: u8 = 2;
const REGISTERED: u8 = 3;
const NOT_LEADER: u8 = 4;
const FAILED: u8 = 5;
const CREATED: u8 = 6;
const MIXING: u8 = 7;
const KEEPING: u8 = 8;
const OPERATING: u8 = 9;
const ORDERED: u8 = 10;
const MOVED: u8 = 11;
const ADVANCED: u8 = 12;
const NOTED: u8 = 13;
const PROTECTING: u8 = 14;
const INSTALLING: u8 = 15;
const CONTROLLING: u8 = 16;
const PARTED: u8 = 17;

const RECORDED: u8 = 1;
const STALE: u8 = 2;

const FOUNDED: u8 = 1;
const TAKEN: u8 = 2;
const SPENT: u8 = 3;

const ALLOWED: u8 = 1;
const ALIKE: u8 = 2;
const UNKNOWN: u8 = 3;

const KEPT: u8 = 1;
const UNKEPT: u8 = 2;

const PROTECTED: u8 = 1;
const UNPROTECTED: u8 = 2;

const INSTALLED: u8 = 1;
const UNINSTALLED: u8 = 2;
const UNADMITTED: u8 = 4;
const UNCONTROLLED: u8 = 5;
const RESERVED: u8 = 6;
const LACKING: u8 = 7;
const MISSING: u8 = 8;

const CONTROLLED: u8 = 1;
const CHARTERED: u8 = 2;

const NONE: u8 = 0;
const SOME: u8 = 1;

/// How many leaders a call follows before it gives up: leadership that
/// keeps moving.
const HOPS: usize = 4;

/// An operation on the meta shard, for its leader to run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Call {
    /// [`allocate`] an id.
    Allocate,
    /// [`report`] a placement.
    Report(Placement),
    /// Read the [`registry`].
    Registry,
    /// [`create`] a namespace.
    Create(Creation),
    /// Record the namespace a [`charter`] names.
    Charter(Chartered),
    /// Give the two namespaces so called leave to [`mix`].
    Mix(NamespaceName, NamespaceName),
    /// [`keep`] the namespace so called as durably as this.
    Keep(NamespaceName, Durability),
    /// [`install`](crate::install) this in the namespace so called.
    Install(NamespaceName, Install),
    /// Install the version of an app this names in the namespace so called,
    /// once every part of its body is there.
    Deliver(NamespaceName, Consignment),
    /// Read the part of this digest of the body of an app, for a version of
    /// one in the namespace so called.
    Part(NamespaceName, Digest),
    /// Hand the region to the operator the handover names: [`operate`].
    Operate(Handover),
    /// Record a move the operator signed: [`order`].
    Order(Order),
    /// Read the operator and every move: [`moves`].
    Moves,
    /// Record how far a move got: [`advance`].
    Advance(Advance),
    /// Record a round of a flush: [`note`].
    Note(Note),
    /// [`protect`] the logs of the namespace so called as this says.
    Protect(NamespaceName, Protection),
    /// [`announce`] what a node serves.
    Announce(Announcement),
    /// Record what a shard's apps [`spend`].
    Spend(Spending),
    /// Have these [`control`] the namespace so called.
    Control(NamespaceName, Controllers),
    /// Read the [`controllers`] of the namespace so called.
    Controllers(NamespaceName),
}

/// What [`create`] is asked to make: a crash fault tolerant namespace's
/// name, and where its first shard is to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creation {
    name: NamespaceName,
    replicas: BTreeSet<NodeId>,
    membership: u64,
}

impl Creation {
    /// A namespace called `name`, whose first shard is on `replicas` at
    /// membership `membership`.
    #[must_use]
    pub const fn new(name: NamespaceName, replicas: BTreeSet<NodeId>, membership: u64) -> Self {
        Self {
            name,
            replicas,
            membership,
        }
    }

    /// Writes it as the module documentation lays a create call out,
    /// after its tag.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        out.extend_from_slice(&self.membership.to_le_bytes());
        put_nodes(out, &self.replicas)
    }

    /// Reads what [`Creation::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let name = NamespaceName::from_bytes(reader.bytes()?)?;
        let membership = reader.read()?;
        Ok(Self::new(name, read_nodes(reader)?, membership))
    }
}

/// What [`charter`] is asked to record: a Byzantine fault tolerant
/// namespace as its committee's charter names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chartered {
    name: NamespaceName,
    namespace: NamespaceId,
    shard: ShardId,
    members: BTreeSet<NodeId>,
}

impl Chartered {
    /// The namespace called `name`, with id `namespace`, whose one shard
    /// `shard` the committee of `members` decides.
    #[must_use]
    pub const fn new(
        name: NamespaceName,
        namespace: NamespaceId,
        shard: ShardId,
        members: BTreeSet<NodeId>,
    ) -> Self {
        Self {
            name,
            namespace,
            shard,
            members,
        }
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &NamespaceName {
        &self.name
    }

    /// Writes it as the module documentation lays a charter call out,
    /// after its tag.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        put_nodes(out, &self.members)
    }

    /// Reads what [`Chartered::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let name = NamespaceName::from_bytes(reader.bytes()?)?;
        let namespace = NamespaceId::new(reader.read()?);
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(name, namespace, shard, read_nodes(reader)?))
    }
}

/// Writes `nodes` as the module documentation lays `nodes` out.
/// Writes `bytes(namespace)`.
fn put_namespace(out: &mut Vec<u8>, namespace: Namespace) -> io::Result<()> {
    let mut encoded = Vec::new();
    namespace.encode(&mut encoded)?;
    put_bytes(out, &encoded)
}

/// Writes what [`Call::Protect`] did, tagged.
fn put_protecting(out: &mut Vec<u8>, protecting: &Protecting) -> io::Result<()> {
    match protecting {
        Protecting::Protected(namespace, protection) => {
            out.extend_from_slice(&[PROTECTING, PROTECTED]);
            put_namespace(out, *namespace)?;
            signing::encode(*protection, out);
        }
        Protecting::Unprotected(namespace) => {
            out.extend_from_slice(&[PROTECTING, UNPROTECTED]);
            put_namespace(out, *namespace)?;
        }
        Protecting::Unknown(name) => {
            out.extend_from_slice(&[PROTECTING, UNKNOWN]);
            put_bytes(out, name.as_str().as_bytes())?;
        }
    }
    Ok(())
}

/// Writes what [`Call::Install`] did, tagged.
fn put_installing(out: &mut Vec<u8>, installing: &Installing) -> io::Result<()> {
    match installing {
        Installing::Installed(namespace) => {
            out.extend_from_slice(&[INSTALLING, INSTALLED]);
            put_namespace(out, *namespace)?;
        }
        Installing::Uninstalled(namespace) => {
            out.extend_from_slice(&[INSTALLING, UNINSTALLED]);
            put_namespace(out, *namespace)?;
        }
        Installing::Unknown(name) => {
            out.extend_from_slice(&[INSTALLING, UNKNOWN]);
            put_bytes(out, name.as_str().as_bytes())?;
        }
        Installing::Unadmitted(namespace, unadmitted) => {
            out.extend_from_slice(&[INSTALLING, UNADMITTED]);
            put_namespace(out, *namespace)?;
            unadmitted.encode(out).map_err(io::Error::other)?;
        }
        Installing::Unkept(namespace) => {
            out.extend_from_slice(&[INSTALLING, MISSING]);
            put_namespace(out, *namespace)?;
        }
        Installing::Uncontrolled(namespace) => {
            out.extend_from_slice(&[INSTALLING, UNCONTROLLED]);
            put_namespace(out, *namespace)?;
        }
        Installing::Reserved(namespace) => {
            out.extend_from_slice(&[INSTALLING, RESERVED]);
            put_namespace(out, *namespace)?;
        }
        Installing::Lacking(parts) => {
            out.extend_from_slice(&[INSTALLING, LACKING]);
            let count = u32::try_from(parts.len()).map_err(io::Error::other)?;
            out.extend_from_slice(&count.to_le_bytes());
            for part in parts {
                part.encode(out);
            }
        }
    }
    Ok(())
}

/// Writes what [`Call::Control`] or [`Call::Controllers`] found, tagged.
fn put_controlling(out: &mut Vec<u8>, controlling: &Controlling) -> io::Result<()> {
    match controlling {
        Controlling::Controlled(namespace, controllers) => {
            out.extend_from_slice(&[CONTROLLING, CONTROLLED]);
            put_namespace(out, *namespace)?;
            put_bytes(out, controllers.to_string().as_bytes())
        }
        Controlling::Chartered(namespace) => {
            out.extend_from_slice(&[CONTROLLING, CHARTERED]);
            put_namespace(out, *namespace)
        }
        Controlling::Unknown(name) => {
            out.extend_from_slice(&[CONTROLLING, UNKNOWN]);
            put_bytes(out, name.as_str().as_bytes())
        }
    }
}

/// Reads what [`put_controlling`] wrote after its first tag.
fn read_controlling(reader: &mut Reader<'_>) -> std::result::Result<Controlling, DecodeError> {
    Ok(match reader.read::<u8>()? {
        CONTROLLED => Controlling::Controlled(
            Namespace::decode(reader.bytes()?)?,
            read_controllers(reader)?,
        ),
        CHARTERED => Controlling::Chartered(Namespace::decode(reader.bytes()?)?),
        UNKNOWN => Controlling::Unknown(NamespaceName::from_bytes(reader.bytes()?)?),
        other => return Err(DecodeError::Tag(other)),
    })
}

/// Reads `bytes(controllers)`.
fn read_controllers(reader: &mut Reader<'_>) -> std::result::Result<Controllers, DecodeError> {
    std::str::from_utf8(reader.bytes()?)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)
}

fn put_nodes(out: &mut Vec<u8>, nodes: &BTreeSet<NodeId>) -> io::Result<()> {
    let count = u32::try_from(nodes.len()).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    for id in nodes {
        out.extend_from_slice(&id.get().to_le_bytes());
    }
    Ok(())
}

/// Reads what [`put_nodes`] wrote off the front of `reader`.
fn read_nodes(reader: &mut Reader<'_>) -> std::result::Result<BTreeSet<NodeId>, DecodeError> {
    let mut nodes = BTreeSet::new();
    for _ in 0..reader.read::<u32>()? {
        let id = NodeId::new(reader.read()?);
        // Strictly ascending, so no id comes twice.
        if nodes.last().is_some_and(|last| *last >= id) {
            return Err(DecodeError::Invalid);
        }
        let _new: bool = nodes.insert(id);
    }
    Ok(nodes)
}

/// How the node a [`Call`] was sent to answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// The id [`Call::Allocate`] took.
    Allocated(ShardId),
    /// What [`Call::Report`] did.
    Reported(Reported),
    /// The registry [`Call::Registry`] read.
    Registry(Registry),
    /// The node does not lead the meta shard; this one does, if it knows.
    NotLeader(Option<NodeId>),
    /// The call failed on the leader, for this reason.
    Failed(String),
    /// What [`Call::Create`] or [`Call::Charter`] did.
    Created(Created),
    /// What [`Call::Mix`] did.
    Mixing(Mixing),
    /// What [`Call::Keep`] did.
    Keeping(Keeping),
    /// What [`Call::Operate`] did.
    Operating(Operating),
    /// What [`Call::Order`] did.
    Ordered(Ordered),
    /// The moves [`Call::Moves`] read.
    Moves(Moves),
    /// What [`Call::Advance`] did.
    Advanced(Advanced),
    /// What [`Call::Note`] did.
    Noted(Noted),
    /// What [`Call::Protect`] did.
    Protecting(Protecting),
    /// What [`Call::Install`] did.
    Installing(Installing),
    /// What [`control`] did, or whom [`controllers`] read.
    Controlling(Controlling),
    /// What [`Call::Part`] read, if the part is recorded and whoever asked
    /// may install apps there.
    Parted(Option<Packed>),
}

impl Call {
    /// The call's bytes, as the module documentation lays them out.
    ///
    /// # Errors
    ///
    /// When a placement is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Allocate => out.push(ALLOCATE),
            Self::Report(placement) => {
                out.push(REPORT);
                let mut encoded = Vec::new();
                placement.encode(&mut encoded)?;
                put_bytes(&mut out, &encoded)?;
            }
            Self::Registry => out.push(REGISTRY),
            Self::Create(creation) => {
                out.push(CREATE);
                creation.encode(&mut out)?;
            }
            Self::Charter(chartered) => {
                out.push(CHARTER);
                chartered.encode(&mut out)?;
            }
            Self::Mix(one, other) => {
                out.push(MIX);
                put_bytes(&mut out, one.as_str().as_bytes())?;
                put_bytes(&mut out, other.as_str().as_bytes())?;
            }
            Self::Keep(name, durability) => {
                out.push(KEEP);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                durability.encode(&mut out);
            }
            Self::Protect(name, protection) => {
                out.push(PROTECT);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                signing::encode(*protection, &mut out);
            }
            Self::Install(name, install) => {
                out.push(INSTALL);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                install.encode(&mut out).map_err(io::Error::other)?;
            }
            Self::Deliver(name, consignment) => {
                out.push(DELIVER);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                consignment.encode(&mut out)?;
            }
            Self::Part(name, digest) => {
                out.push(PART);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                digest.encode(&mut out);
            }
            Self::Operate(handover) => {
                out.push(OPERATE);
                handover.encode(&mut out)?;
            }
            Self::Order(order) => {
                out.push(ORDER);
                order.encode(&mut out)?;
            }
            Self::Moves => out.push(MOVES),
            Self::Advance(advance) => {
                out.push(ADVANCE);
                advance.encode(&mut out)?;
            }
            Self::Note(note) => {
                out.push(NOTE);
                note.encode(&mut out)?;
            }
            Self::Announce(announcement) => {
                out.push(ANNOUNCE);
                announcement.encode(&mut out)?;
            }
            Self::Spend(spending) => {
                out.push(SPEND);
                spending.encode(&mut out)?;
            }
            Self::Control(name, controllers) => {
                out.push(CONTROL);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                put_bytes(&mut out, controllers.to_string().as_bytes())?;
            }
            Self::Controllers(name) => {
                out.push(CONTROLLERS);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
        }
        Ok(out)
    }

    /// Decodes what [`Call::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole call.
    pub fn decode(bytes: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let call = match reader.read::<u8>()? {
            ALLOCATE => Self::Allocate,
            REPORT => Self::Report(Placement::decode(reader.bytes()?)?),
            REGISTRY => Self::Registry,
            CREATE => Self::Create(Creation::decode(&mut reader)?),
            CHARTER => Self::Charter(Chartered::decode(&mut reader)?),
            MIX => Self::Mix(
                NamespaceName::from_bytes(reader.bytes()?)?,
                NamespaceName::from_bytes(reader.bytes()?)?,
            ),
            KEEP => Self::Keep(
                NamespaceName::from_bytes(reader.bytes()?)?,
                Durability::decode(&mut reader)?,
            ),
            PROTECT => Self::Protect(
                NamespaceName::from_bytes(reader.bytes()?)?,
                signing::decode(&mut reader)?,
            ),
            INSTALL => Self::Install(
                NamespaceName::from_bytes(reader.bytes()?)?,
                Install::decode(&mut reader)?,
            ),
            DELIVER => Self::Deliver(
                NamespaceName::from_bytes(reader.bytes()?)?,
                Consignment::decode(&mut reader)?,
            ),
            PART => Self::Part(
                NamespaceName::from_bytes(reader.bytes()?)?,
                Digest::decode(&mut reader)?,
            ),
            OPERATE => Self::Operate(Handover::decode(&mut reader)?),
            ORDER => Self::Order(Order::decode(&mut reader)?),
            MOVES => Self::Moves,
            ADVANCE => Self::Advance(Advance::decode(&mut reader)?),
            NOTE => Self::Note(Note::decode(&mut reader)?),
            ANNOUNCE => Self::Announce(Announcement::decode(&mut reader)?),
            SPEND => Self::Spend(Spending::decode(&mut reader)?),
            CONTROL => Self::Control(
                NamespaceName::from_bytes(reader.bytes()?)?,
                read_controllers(&mut reader)?,
            ),
            CONTROLLERS => Self::Controllers(NamespaceName::from_bytes(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(call)
    }
}

impl Answer {
    /// The answer's bytes, as the module documentation lays them out.
    ///
    /// # Errors
    ///
    /// When something is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Allocated(id) => {
                out.push(ALLOCATED);
                out.extend_from_slice(&id.get().to_le_bytes());
            }
            Self::Reported(reported) => {
                out.push(REPORTED);
                out.push(match reported {
                    Reported::Recorded => RECORDED,
                    Reported::Stale => STALE,
                });
            }
            Self::Registry(registry) => {
                out.push(REGISTERED);
                registry.encode(&mut out)?;
            }
            Self::NotLeader(leader) => {
                out.push(NOT_LEADER);
                match leader {
                    Some(id) => {
                        out.push(SOME);
                        out.extend_from_slice(&id.get().to_le_bytes());
                    }
                    None => out.push(NONE),
                }
            }
            Self::Failed(reason) => {
                out.push(FAILED);
                put_bytes(&mut out, reason.as_bytes())?;
            }
            Self::Created(Created::Founded(shard)) => {
                out.extend_from_slice(&[CREATED, FOUNDED]);
                shard.encode(&mut out)?;
            }
            Self::Created(Created::Taken(namespace)) => {
                out.extend_from_slice(&[CREATED, TAKEN]);
                put_namespace(&mut out, *namespace)?;
            }
            Self::Created(Created::Spent) => out.extend_from_slice(&[CREATED, SPENT]),
            Self::Mixing(Mixing::Allowed(mix)) => {
                out.extend_from_slice(&[MIXING, ALLOWED]);
                mix.encode(&mut out);
            }
            Self::Mixing(Mixing::Alike) => out.extend_from_slice(&[MIXING, ALIKE]),
            Self::Mixing(Mixing::Unknown(name)) => {
                out.extend_from_slice(&[MIXING, UNKNOWN]);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
            Self::Keeping(Keeping::Kept(namespace, durability)) => {
                out.extend_from_slice(&[KEEPING, KEPT]);
                put_namespace(&mut out, *namespace)?;
                durability.encode(&mut out);
            }
            Self::Keeping(Keeping::Unkept(namespace)) => {
                out.extend_from_slice(&[KEEPING, UNKEPT]);
                put_namespace(&mut out, *namespace)?;
            }
            Self::Keeping(Keeping::Unknown(name)) => {
                out.extend_from_slice(&[KEEPING, UNKNOWN]);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
            Self::Protecting(protecting) => put_protecting(&mut out, protecting)?,
            Self::Installing(installing) => put_installing(&mut out, installing)?,
            Self::Controlling(controlling) => put_controlling(&mut out, controlling)?,
            Self::Parted(None) => out.extend_from_slice(&[PARTED, NONE]),
            Self::Parted(Some(part)) => {
                out.extend_from_slice(&[PARTED, SOME]);
                put_bytes(&mut out, part.bytes())?;
            }
            Self::Operating(operating) => {
                out.push(OPERATING);
                operating.encode(&mut out);
            }
            Self::Ordered(ordered) => {
                out.push(ORDERED);
                ordered.encode(&mut out)?;
            }
            Self::Moves(moves) => {
                out.push(MOVED);
                moves.encode(&mut out)?;
            }
            Self::Advanced(advanced) => {
                out.push(ADVANCED);
                advanced.encode(&mut out)?;
            }
            Self::Noted(noted) => {
                out.push(NOTED);
                noted.encode(&mut out);
            }
        }
        Ok(out)
    }

    /// Decodes what [`Answer::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole answer.
    pub fn decode(bytes: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let answer = match reader.read::<u8>()? {
            ALLOCATED => Self::Allocated(ShardId::new(reader.read()?)),
            REPORTED => Self::Reported(match reader.read::<u8>()? {
                RECORDED => Reported::Recorded,
                STALE => Reported::Stale,
                other => return Err(DecodeError::Tag(other)),
            }),
            REGISTERED => Self::Registry(Registry::decode(&mut reader)?),
            NOT_LEADER => Self::NotLeader(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(NodeId::new(reader.read()?)),
                other => return Err(DecodeError::Tag(other)),
            }),
            FAILED => Self::Failed(
                String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)?,
            ),
            CREATED => Self::Created(match reader.read::<u8>()? {
                FOUNDED => Created::Founded(Shard::decode(&mut reader)?),
                TAKEN => Created::Taken(Namespace::decode(reader.bytes()?)?),
                SPENT => Created::Spent,
                other => return Err(DecodeError::Tag(other)),
            }),
            MIXING => Self::Mixing(match reader.read::<u8>()? {
                ALLOWED => Mixing::Allowed(Mix::decode(&mut reader)?),
                ALIKE => Mixing::Alike,
                UNKNOWN => Mixing::Unknown(NamespaceName::from_bytes(reader.bytes()?)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            KEEPING => Self::Keeping(match reader.read::<u8>()? {
                KEPT => Keeping::Kept(
                    Namespace::decode(reader.bytes()?)?,
                    Durability::decode(&mut reader)?,
                ),
                UNKEPT => Keeping::Unkept(Namespace::decode(reader.bytes()?)?),
                UNKNOWN => Keeping::Unknown(NamespaceName::from_bytes(reader.bytes()?)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            PROTECTING => Self::Protecting(match reader.read::<u8>()? {
                PROTECTED => Protecting::Protected(
                    Namespace::decode(reader.bytes()?)?,
                    signing::decode(&mut reader)?,
                ),
                UNPROTECTED => Protecting::Unprotected(Namespace::decode(reader.bytes()?)?),
                UNKNOWN => Protecting::Unknown(NamespaceName::from_bytes(reader.bytes()?)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            INSTALLING => Self::Installing(match reader.read::<u8>()? {
                INSTALLED => Installing::Installed(Namespace::decode(reader.bytes()?)?),
                UNINSTALLED => Installing::Uninstalled(Namespace::decode(reader.bytes()?)?),
                UNKNOWN => Installing::Unknown(NamespaceName::from_bytes(reader.bytes()?)?),
                UNADMITTED => Installing::Unadmitted(
                    Namespace::decode(reader.bytes()?)?,
                    Unadmitted::decode(&mut reader)?,
                ),
                MISSING => Installing::Unkept(Namespace::decode(reader.bytes()?)?),
                UNCONTROLLED => Installing::Uncontrolled(Namespace::decode(reader.bytes()?)?),
                RESERVED => Installing::Reserved(Namespace::decode(reader.bytes()?)?),
                LACKING => Installing::Lacking(read_lacking(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            CONTROLLING => Self::Controlling(read_controlling(&mut reader)?),
            PARTED => Self::Parted(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Packed::kept(reader.bytes()?)),
                other => return Err(DecodeError::Tag(other)),
            }),
            OPERATING => Self::Operating(Operating::decode(&mut reader)?),
            ORDERED => Self::Ordered(Ordered::decode(&mut reader)?),
            MOVED => Self::Moves(Moves::decode(&mut reader)?),
            ADVANCED => Self::Advanced(Advanced::decode(&mut reader)?),
            NOTED => Self::Noted(Noted::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(answer)
    }
}

/// Reads the parts of an [`Installing::Lacking`].
fn read_lacking(reader: &mut Reader<'_>) -> std::result::Result<Vec<Lacked>, DecodeError> {
    let mut parts = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        parts.push(Lacked::decode(reader)?);
    }
    Ok(parts)
}

/// Runs `call` on `meta`, this node's replica of the meta shard, as its
/// leader would: what a node answers a call from another.
pub async fn answer(meta: &impl Replicated, call: &Call) -> Answer {
    let answered = match call {
        Call::Allocate => allocate(meta).await.map(Answer::Allocated),
        Call::Report(placement) => report(meta, placement).await.map(Answer::Reported),
        Call::Registry => registry(meta).await.map(Answer::Registry),
        Call::Create(creation) => create(
            meta,
            &creation.name,
            &creation.replicas,
            creation.membership,
        )
        .await
        .map(Answer::Created),
        Call::Charter(chartered) => charter(
            meta,
            &chartered.name,
            chartered.namespace,
            chartered.shard,
            &chartered.members,
        )
        .await
        .map(Answer::Created),
        Call::Mix(one, other) => mix(meta, one, other).await.map(Answer::Mixing),
        Call::Keep(name, durability) => keep(meta, name, *durability).await.map(Answer::Keeping),
        Call::Install(name, install) => crate::client::install(meta, name, install)
            .await
            .map(Answer::Installing),
        Call::Deliver(name, sent) => deliver(meta, name, sent, Installer::Operator)
            .await
            .map(Answer::Installing),
        Call::Part(name, digest) => part(meta, name, *digest, Installer::Operator)
            .await
            .map(Answer::Parted),
        Call::Operate(handover) => operate(meta, handover).await.map(Answer::Operating),
        Call::Order(given) => order(meta, given).await.map(Answer::Ordered),
        Call::Moves => moves(meta).await.map(Answer::Moves),
        Call::Advance(given) => advance(meta, *given).await.map(Answer::Advanced),
        Call::Note(given) => note(meta, given).await.map(Answer::Noted),
        Call::Protect(name, protection) => protect(meta, name, *protection)
            .await
            .map(Answer::Protecting),
        Call::Announce(announcement) => announce(meta, announcement).await.map(Answer::Reported),
        Call::Spend(spending) => spend(meta, spending).await.map(Answer::Reported),
        Call::Control(name, them) => control(meta, name, them).await.map(Answer::Controlling),
        Call::Controllers(name) => controllers(meta, name).await.map(Answer::Controlling),
    };
    settled(answered)
}

/// Runs `call` as [`answer`] does, for whoever joined with `key`.
///
/// `None` when it is not a client's to ask. A client reads who controls a
/// namespace, and has it install what a controller may, if `key` is one's.
pub async fn answer_client(
    meta: &impl Replicated,
    call: &Call,
    key: &VerifyingKey,
) -> Option<Answer> {
    if let Call::Install(name, install) = call {
        let installed = install_as(meta, name, install, Installer::Client(key)).await;
        return Some(settled(installed.map(Answer::Installing)));
    }
    if let Call::Deliver(name, sent) = call {
        let installed = deliver(meta, name, sent, Installer::Client(key)).await;
        return Some(settled(installed.map(Answer::Installing)));
    }
    if let Call::Part(name, digest) = call {
        let found = part(meta, name, *digest, Installer::Client(key)).await;
        return Some(settled(found.map(Answer::Parted)));
    }
    if matches!(call, Call::Controllers(_)) {
        return Some(answer(meta, call).await);
    }
    None
}

/// The answer that says how `answered` ended.
fn settled(answered: Result<Answer>) -> Answer {
    answered.unwrap_or_else(|error| {
        if let MetaError::Consensus(oleaph_consensus::Error::NotLeader { leader }) = &error {
            return Answer::NotLeader(*leader);
        }
        Answer::Failed(error.to_string())
    })
}

/// Sends a [`Call`] to another node and reads its [`Answer`]: the
/// transport's side of [`Meta`].
pub trait Ask: Sync {
    /// Sends `call` to `node`, reached as `peer`, which answers it with
    /// [`answer`].
    fn ask(
        &self,
        node: NodeId,
        peer: &Peer,
        call: &Call,
    ) -> impl Future<Output = io::Result<Answer>> + Send;
}

/// The meta shard as a node sees it: its own replica of the meta shard,
/// and an [`Ask`] to reach the others.
#[derive(Debug)]
pub struct Meta<'node, R, A> {
    replica: &'node R,
    ask: &'node A,
}

impl<'node, R: Replicated, A: Ask> Meta<'node, R, A> {
    /// The meta shard through `replica`, this node's replica of it,
    /// asking other nodes through `ask`.
    #[must_use]
    pub const fn new(replica: &'node R, ask: &'node A) -> Self {
        Self { replica, ask }
    }

    /// [`allocate`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`allocate`], and as [`Meta::call`].
    pub async fn allocate(&self) -> Result<ShardId> {
        let answer = self.call(Call::Allocate).await?;
        let Answer::Allocated(id) = answer else {
            return Err(unanswered(answer));
        };
        Ok(id)
    }

    /// [`report`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`report`], and as [`Meta::call`].
    pub async fn report(&self, placement: &Placement) -> Result<Reported> {
        let answer = self.call(Call::Report(placement.clone())).await?;
        let Answer::Reported(reported) = answer else {
            return Err(unanswered(answer));
        };
        Ok(reported)
    }

    /// [`spend`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`spend`], and as [`Meta::call`].
    pub async fn spend(&self, spending: Spending) -> Result<Reported> {
        let answer = self.call(Call::Spend(spending)).await?;
        let Answer::Reported(reported) = answer else {
            return Err(unanswered(answer));
        };
        Ok(reported)
    }

    /// [`announce`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`announce`], and as [`Meta::call`].
    pub async fn announce(&self, announcement: Announcement) -> Result<Reported> {
        let answer = self.call(Call::Announce(announcement)).await?;
        let Answer::Reported(reported) = answer else {
            return Err(unanswered(answer));
        };
        Ok(reported)
    }

    /// [`registry`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`registry`], and as [`Meta::call`].
    pub async fn registry(&self) -> Result<Registry> {
        let answer = self.call(Call::Registry).await?;
        let Answer::Registry(registry) = answer else {
            return Err(unanswered(answer));
        };
        Ok(registry)
    }

    /// [`create`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`create`], and as [`Meta::call`].
    pub async fn create(&self, creation: Creation) -> Result<Created> {
        self.created(Call::Create(creation)).await
    }

    /// [`charter`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`charter`], and as [`Meta::call`].
    pub async fn charter(&self, chartered: Chartered) -> Result<Created> {
        self.created(Call::Charter(chartered)).await
    }

    /// [`mix`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`mix`], and as [`Meta::call`].
    pub async fn mix(&self, one: NamespaceName, other: NamespaceName) -> Result<Mixing> {
        let answer = self.call(Call::Mix(one, other)).await?;
        let Answer::Mixing(mixing) = answer else {
            return Err(unanswered(answer));
        };
        Ok(mixing)
    }

    /// [`keep`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`keep`], and as [`Meta::call`].
    pub async fn keep(&self, name: NamespaceName, durability: Durability) -> Result<Keeping> {
        let answer = self.call(Call::Keep(name, durability)).await?;
        let Answer::Keeping(keeping) = answer else {
            return Err(unanswered(answer));
        };
        Ok(keeping)
    }

    /// [`install`](crate::install) on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`install`](crate::install), and as [`Meta::call`].
    pub async fn install(&self, name: NamespaceName, install: Install) -> Result<Installing> {
        install_by(name, install, |call| self.call(call)).await
    }

    /// [`control`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`control`], and as [`Meta::call`].
    pub async fn control(&self, name: NamespaceName, them: Controllers) -> Result<Controlling> {
        controlling(self.call(Call::Control(name, them)).await?)
    }

    /// [`controllers`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`controllers`], and as [`Meta::call`].
    pub async fn controllers(&self, name: NamespaceName) -> Result<Controlling> {
        controlling(self.call(Call::Controllers(name)).await?)
    }

    /// [`protect`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`protect`], and as [`Meta::call`].
    pub async fn protect(&self, name: NamespaceName, protection: Protection) -> Result<Protecting> {
        let answer = self.call(Call::Protect(name, protection)).await?;
        let Answer::Protecting(protecting) = answer else {
            return Err(unanswered(answer));
        };
        Ok(protecting)
    }

    /// [`operate`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`operate`], and as [`Meta::call`].
    pub async fn operate(&self, handover: Handover) -> Result<Operating> {
        let answer = self.call(Call::Operate(handover)).await?;
        let Answer::Operating(operating) = answer else {
            return Err(unanswered(answer));
        };
        Ok(operating)
    }

    /// [`order`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`order`], and as [`Meta::call`].
    pub async fn order(&self, given: Order) -> Result<Ordered> {
        let answer = self.call(Call::Order(given)).await?;
        let Answer::Ordered(ordered) = answer else {
            return Err(unanswered(answer));
        };
        Ok(ordered)
    }

    /// [`advance`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`advance`], and as [`Meta::call`].
    pub async fn advance(&self, given: Advance) -> Result<Advanced> {
        let answer = self.call(Call::Advance(given)).await?;
        let Answer::Advanced(advanced) = answer else {
            return Err(unanswered(answer));
        };
        Ok(advanced)
    }

    /// [`note`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`note`], and as [`Meta::call`].
    pub async fn note(&self, given: Note) -> Result<Noted> {
        let answer = self.call(Call::Note(given)).await?;
        let Answer::Noted(noted) = answer else {
            return Err(unanswered(answer));
        };
        Ok(noted)
    }

    /// [`moves`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`moves`], and as [`Meta::call`].
    pub async fn moves(&self) -> Result<Moves> {
        let answer = self.call(Call::Moves).await?;
        let Answer::Moves(moves) = answer else {
            return Err(unanswered(answer));
        };
        Ok(moves)
    }

    /// Runs `call`, which makes a namespace, and returns what it made.
    async fn created(&self, call: Call) -> Result<Created> {
        let answer = self.call(call).await?;
        let Answer::Created(created) = answer else {
            return Err(unanswered(answer));
        };
        Ok(created)
    }

    /// Runs `call` where this node's replica routes writes, following the
    /// leader each node it asks names, and returns the last answer.
    ///
    /// # Errors
    ///
    /// [`MetaError::Unreachable`] when a node cannot be asked, or is not in
    /// the meta shard's membership.
    pub async fn call(&self, call: Call) -> Result<Answer> {
        follow(self.replica.route().node(self.replica.node()), |node| {
            self.call_on(node, &call)
        })
        .await
    }

    /// Runs `call` on `node`: on this node's replica, or by asking.
    async fn call_on(&self, node: NodeId, call: &Call) -> Result<Answer> {
        if node == self.replica.node() {
            return Ok(answer(self.replica, call).await);
        }
        let unreachable = |source| MetaError::Unreachable { node, source };
        let members = self.replica.members();
        let peer = members
            .peer(node)
            .ok_or_else(|| unreachable(io::Error::other("not in the meta shard's membership")))?;
        self.ask.ask(node, peer, call).await.map_err(unreachable)
    }
}

/// Has the namespace called `name` install `install` by the calls `ask` runs
/// where the meta shard leads: the body of an app goes in the parts the
/// records lack.
async fn install_by<F>(
    name: NamespaceName,
    install: Install,
    ask: impl Fn(Call) -> F + Send + Sync,
) -> Result<Installing>
where
    F: Future<Output = Result<Answer>> + Send,
{
    if let Some(version) = Consignment::version(&install) {
        let send = |sent| {
            let asked = ask(Call::Deliver(name.clone(), sent));
            async move { asked.await.and_then(installing) }
        };
        let fetch = |digest| {
            let asked = ask(Call::Part(name.clone(), digest));
            async move { asked.await.and_then(parted) }
        };
        return Consignment::send(version, send, fetch).await;
    }
    ask(Call::Install(name, install)).await.and_then(installing)
}

/// The part of an app's body that `answer` brings, if there is one.
fn parted(answer: Answer) -> Result<Option<Packed>> {
    let Answer::Parted(part) = answer else {
        return Err(unanswered(answer));
    };
    Ok(part)
}

/// What installing something came to, as `answer` says.
fn installing(answer: Answer) -> Result<Installing> {
    let Answer::Installing(installing) = answer else {
        return Err(unanswered(answer));
    };
    Ok(installing)
}

/// Who controls a namespace, as `answer` says.
fn controlling(answer: Answer) -> Result<Controlling> {
    let Answer::Controlling(controlling) = answer else {
        return Err(unanswered(answer));
    };
    Ok(controlling)
}

/// The meta shard as a controller sees it, which joined the cluster as a
/// client and holds no replica: the nodes it knows, and an [`Ask`] to
/// reach them.
#[derive(Debug)]
pub struct Outside<'client, A> {
    nodes: &'client BTreeMap<NodeId, Peer>,
    ask: &'client A,
}

impl<'client, A: Ask> Outside<'client, A> {
    /// The meta shard through `nodes`, asked through `ask`.
    #[must_use]
    pub const fn new(nodes: &'client BTreeMap<NodeId, Peer>, ask: &'client A) -> Self {
        Self { nodes, ask }
    }

    /// Has the namespace called `name` install `install`, as a controller.
    /// It first finds the leader by a small question, so that an app's
    /// body travels once.
    ///
    /// # Errors
    ///
    /// [`MetaError::Unreachable`] or [`MetaError::NoLeader`] when no node
    /// it knows leads it to the leader, and as [`install`](crate::install).
    pub async fn install(&self, name: NamespaceName, install: Install) -> Result<Installing> {
        let (leader, found) = self.found(&Call::Controllers(name.clone())).await?;
        match found {
            Controlling::Controlled(..) => {}
            Controlling::Chartered(namespace) => return Ok(Installing::Uninstalled(namespace)),
            Controlling::Unknown(unknown) => return Ok(Installing::Unknown(unknown)),
        }
        install_by(name, install, |call| async move {
            follow(Some(leader), |node| self.ask_on(node, &call)).await
        })
        .await
    }

    /// What `question` finds of who controls a namespace, and the leader
    /// that answered it: found from each node it knows, until one leads to
    /// it.
    async fn found(&self, question: &Call) -> Result<(NodeId, Controlling)> {
        let mut last = MetaError::NoLeader;
        for &first in self.nodes.keys() {
            let mut asked = first;
            let answer = follow(Some(first), |node| {
                asked = node;
                self.ask_on(node, question)
            });
            match answer.await.and_then(controlling) {
                Ok(found) => return Ok((asked, found)),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// Runs `call` on `node`.
    async fn ask_on(&self, node: NodeId, call: &Call) -> Result<Answer> {
        let unreachable = |source| MetaError::Unreachable { node, source };
        let peer = self
            .nodes
            .get(&node)
            .ok_or_else(|| unreachable(io::Error::other("not a node this client knows")))?;
        self.ask.ask(node, peer, call).await.map_err(unreachable)
    }
}

/// Asks `leader`, then each leader a node that does not lead names, for at
/// most [`HOPS`] asks, and returns the last answer: `NotLeader` when no
/// node asked leads, or when a node names itself or no one.
async fn follow<F, Fut>(mut leader: Option<NodeId>, mut ask: F) -> Result<Answer>
where
    F: FnMut(NodeId) -> Fut,
    Fut: Future<Output = Result<Answer>>,
{
    let mut answer = Answer::NotLeader(leader);
    for _ in 0..HOPS {
        let Some(target) = leader else {
            break;
        };
        answer = ask(target).await?;
        let Answer::NotLeader(next) = answer else {
            break;
        };
        if next == Some(target) {
            break;
        }
        leader = next;
    }
    Ok(answer)
}

/// The error for an answer that is not the one the call expects.
fn unanswered(answer: Answer) -> MetaError {
    match answer {
        Answer::NotLeader(_) => MetaError::NoLeader,
        Answer::Failed(reason) => MetaError::Remote(reason),
        Answer::Allocated(_)
        | Answer::Reported(_)
        | Answer::Registry(_)
        | Answer::Created(_)
        | Answer::Mixing(_)
        | Answer::Keeping(_)
        | Answer::Installing(_)
        | Answer::Controlling(_)
        | Answer::Parted(_)
        | Answer::Operating(_)
        | Answer::Ordered(_)
        | Answer::Moves(_)
        | Answer::Advanced(_)
        | Answer::Noted(_)
        | Answer::Protecting(_) => MetaError::Mismatch,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use futures_util::FutureExt as _;
    use oleaph_codec::{DecodeError, Reader, put_bytes};
    use oleaph_consensus::NodeId;
    use oleaph_shard::ShardId;
    use proptest::prelude::*;

    use oleaph_shard::NamespaceId;

    use super::{Answer, Call, Chartered, Creation, HOPS, follow};
    use oleaph_storage::{AppName, Digest, Install, Packed, ParcelDigest, Span, Spent, Writers};

    use crate::NamespaceName;
    use crate::alone::Alone;
    use crate::apps::{Day, Spending};

    use crate::apps::Installing;
    use crate::apps::controllers::Controllers;
    use crate::client::Controlling;
    use crate::client::{Created, Keeping, Mixing, Protecting};
    use crate::moving::operator::tests::{operator, signer};
    use crate::moving::operator::{Handover, Operating, Unhanded};
    use crate::moving::tests::stages;
    use crate::moving::{
        Advance, Advanced, Destination, Flushed, Mark, Medium, Move, Moves, Note, Noted, Order,
        Ordered, Unordered,
    };
    use crate::namespace::durability::tests::durabilities;
    use crate::namespace::mix::tests::mixes;
    use crate::namespace::signing::tests::protections;
    use crate::namespace::tests::{names, namespaces};
    use crate::nodes::announcement::tests::announcements;
    use crate::nodes::announcement::tests::gateways;
    use crate::nodes::placement::Reported;
    use crate::nodes::placement::tests::{placements, shards};
    use crate::registry::Registry;

    /// A registry of `placements`, one per shard but the meta shard, and
    /// `next`.
    fn registry(
        next: u64,
        placements: Vec<crate::Placement>,
        gateways: Vec<crate::Gateway>,
    ) -> Registry {
        let by_id: BTreeMap<_, _> = placements
            .into_iter()
            .filter(|placement| placement.id() != ShardId::META)
            .map(|placement| (placement.id(), placement))
            .collect();
        let by_node: BTreeMap<_, _> = gateways
            .into_iter()
            .map(|gateway| (gateway.node(), gateway))
            .collect();
        let mut out = next.to_le_bytes().to_vec();
        out.extend_from_slice(&u32::try_from(by_id.len()).unwrap().to_le_bytes());
        for placement in by_id.values() {
            let mut encoded = Vec::new();
            placement.encode(&mut encoded).unwrap();
            put_bytes(&mut out, &encoded).unwrap();
        }
        // No namespaces, mixes, durabilities, signers, apps, guarded
        // namespaces, fuels, fuels of reads, heaps, bodies, destinations, searchable
        // namespaces, grants
        // or spending.
        out.extend_from_slice(&[0; 60]);
        out.extend_from_slice(&u32::try_from(by_node.len()).unwrap().to_le_bytes());
        for gateway in by_node.values() {
            gateway.encode(&mut out);
        }
        // No judges, no keepers, and no layout ever.
        out.extend_from_slice(&[0; 18]);
        Registry::decode(&mut Reader::new(&out)).unwrap()
    }

    fn creations() -> impl Strategy<Value = Creation> {
        (
            names(),
            proptest::collection::btree_set(any::<u64>(), 0..4),
            any::<u64>(),
        )
            .prop_map(|(name, replicas, membership)| {
                let replicas = replicas.into_iter().map(NodeId::new).collect();
                Creation::new(name, replicas, membership)
            })
    }

    fn charters() -> impl Strategy<Value = Chartered> {
        (
            names(),
            any::<u32>(),
            any::<u64>(),
            proptest::collection::btree_set(any::<u64>(), 0..4),
        )
            .prop_map(|(name, namespace, shard, members)| {
                let members = members.into_iter().map(NodeId::new).collect();
                Chartered::new(
                    name,
                    NamespaceId::new(namespace),
                    ShardId::new(shard),
                    members,
                )
            })
    }

    fn installs() -> impl Strategy<Value = Install> {
        let app = || "[a-z]{1,8}".prop_map(|name| name.parse::<AppName>().expect("a name"));
        prop_oneof![
            (app(), proptest::collection::vec(any::<u8>(), 0..8))
                .prop_map(|(app, body)| Install::App { app, body }),
            app().prop_map(Install::Removal),
            Just(Install::Writers(Writers::Apps)),
            Just(Install::Writers(Writers::Anyone)),
        ]
    }

    fn spendings() -> impl Strategy<Value = Spending> {
        (
            any::<u32>(),
            any::<u64>(),
            any::<u64>(),
            proptest::collection::vec(("[a-z]{1,8}", any::<u64>(), any::<u64>()), 0..4),
        )
            .prop_map(|(namespace, shard, day, apps)| {
                let apps = apps
                    .into_iter()
                    .map(|(name, fuel, stored)| {
                        let app = name.parse::<AppName>().expect("a name");
                        (app, Spent::new(fuel, stored))
                    })
                    .collect::<Vec<_>>();
                Spending::new(
                    (NamespaceId::new(namespace), ShardId::new(shard)),
                    Day::new(day),
                    apps,
                )
            })
    }

    fn controllers() -> impl Strategy<Value = Controllers> {
        proptest::collection::vec(any::<u8>(), 0..3).prop_map(|seeds| {
            let keys: Vec<String> = seeds
                .into_iter()
                .map(|seed| {
                    oleaph_crypto::NodeSecret::from_seed([seed; 32])
                        .public_key(oleaph_crypto::KeyPurpose::Transport)
                        .to_string()
                })
                .collect();
            keys.join(" ").parse().unwrap_or_default()
        })
    }

    fn calls() -> impl Strategy<Value = Call> {
        prop_oneof![
            Just(Call::Allocate),
            Just(Call::Registry),
            placements().prop_map(Call::Report),
            creations().prop_map(Call::Create),
            charters().prop_map(Call::Charter),
            (names(), names()).prop_map(|(one, other)| Call::Mix(one, other)),
            (names(), durabilities()).prop_map(|(name, durability)| Call::Keep(name, durability)),
            (names(), protections()).prop_map(|(name, protection)| Call::Protect(name, protection)),
            (names(), installs()).prop_map(|(name, install)| Call::Install(name, install)),
            (names(), crate::apps::bodies::tests::consignments())
                .prop_map(|(name, sent)| Call::Deliver(name, sent)),
            (names(), any::<[u8; 32]>())
                .prop_map(|(name, seed)| Call::Part(name, Digest::component(&seed))),
            (names(), controllers()).prop_map(|(name, them)| Call::Control(name, them)),
            names().prop_map(Call::Controllers),
            (any::<u8>(), any::<u64>()).prop_map(|(seed, serial)| {
                Call::Operate(Handover::sign(operator(seed, serial), &signer(seed)))
            }),
            orders().prop_map(Call::Order),
            Just(Call::Moves),
            announcements().prop_map(Call::Announce),
            spendings().prop_map(Call::Spend),
            (any::<u64>(), stages())
                .prop_map(|(serial, stage)| Call::Advance(Advance::new(serial, stage))),
            (
                any::<u64>(),
                proptest::collection::btree_set(proptest::collection::vec(any::<u8>(), 0..4), 0..4)
            )
                .prop_map(|(serial, lasts)| {
                    let marks = lasts
                        .into_iter()
                        .map(|last| Mark::new(last, ParcelDigest::new([3; 32])))
                        .collect();
                    Call::Note(Note::new(serial, Flushed::default().following(marks)))
                }),
        ]
    }

    fn answers() -> impl Strategy<Value = Answer> {
        prop_oneof![
            any::<u64>().prop_map(|id| Answer::Allocated(ShardId::new(id))),
            Just(Answer::Reported(Reported::Recorded)),
            Just(Answer::Reported(Reported::Stale)),
            (
                any::<u64>(),
                proptest::collection::vec(placements(), 0..3),
                proptest::collection::vec(gateways(), 0..3)
            )
                .prop_map(|(next, placements, gateways)| {
                    Answer::Registry(registry(next, placements, gateways))
                }),
            proptest::option::of(any::<u64>())
                .prop_map(|leader| Answer::NotLeader(leader.map(NodeId::new))),
            ".{0,8}".prop_map(Answer::Failed),
            shards().prop_map(|shard| Answer::Created(Created::Founded(shard))),
            namespaces().prop_map(|namespace| Answer::Created(Created::Taken(namespace))),
            Just(Answer::Created(Created::Spent)),
            mixes().prop_map(|mix| Answer::Mixing(Mixing::Allowed(mix))),
            Just(Answer::Mixing(Mixing::Alike)),
            names().prop_map(|name| Answer::Mixing(Mixing::Unknown(name))),
            (namespaces(), durabilities()).prop_map(|(namespace, durability)| {
                Answer::Keeping(Keeping::Kept(namespace, durability))
            }),
            namespaces().prop_map(|namespace| Answer::Keeping(Keeping::Unkept(namespace))),
            names().prop_map(|name| Answer::Keeping(Keeping::Unknown(name))),
            (namespaces(), protections()).prop_map(|(namespace, protection)| {
                Answer::Protecting(Protecting::Protected(namespace, protection))
            }),
            namespaces()
                .prop_map(|namespace| Answer::Protecting(Protecting::Unprotected(namespace))),
            names().prop_map(|name| Answer::Protecting(Protecting::Unknown(name))),
            namespaces().prop_map(|namespace| Answer::Installing(Installing::Installed(namespace))),
            namespaces()
                .prop_map(|namespace| Answer::Installing(Installing::Uninstalled(namespace))),
            names().prop_map(|name| Answer::Installing(Installing::Unknown(name))),
            namespaces()
                .prop_map(|namespace| Answer::Installing(Installing::Uncontrolled(namespace))),
            namespaces().prop_map(|namespace| Answer::Installing(Installing::Reserved(namespace))),
            namespaces().prop_map(|namespace| Answer::Installing(Installing::Unkept(namespace))),
            crate::apps::bodies::tests::lacked()
                .prop_map(|parts| Answer::Installing(Installing::Lacking(parts))),
            Just(Answer::Parted(None)),
            proptest::collection::vec(any::<u8>(), 0..8)
                .prop_map(|part| Answer::Parted(Some(Packed::kept(&part)))),
            (namespaces(), controllers()).prop_map(|(namespace, them)| {
                Answer::Controlling(Controlling::Controlled(namespace, them))
            }),
            namespaces()
                .prop_map(|namespace| Answer::Controlling(Controlling::Chartered(namespace))),
            names().prop_map(|name| Answer::Controlling(Controlling::Unknown(name))),
            (namespaces(), ".{0,8}").prop_map(|(namespace, says)| Answer::Installing(
                Installing::Unadmitted(namespace, oleaph_storage::Unadmitted::Unfit(says))
            )),
            namespaces().prop_map(|namespace| Answer::Installing(Installing::Unadmitted(
                namespace,
                oleaph_storage::Unadmitted::Uninterpreted
            ))),
            Just(Answer::Operating(Operating::Handed)),
            Just(Answer::Operating(Operating::Unhanded(Unhanded::Forged))),
            any::<u64>()
                .prop_map(|serial| Answer::Operating(Operating::Unhanded(Unhanded::Stale(serial)))),
            any::<u64>().prop_map(|serial| Answer::Ordered(Ordered::Recorded(serial))),
            Just(Answer::Ordered(Ordered::Unordered(Unordered::Forged))),
            Just(Answer::Ordered(Ordered::Unordered(Unordered::Unoperated))),
            any::<u64>()
                .prop_map(|next| Answer::Ordered(Ordered::Unordered(Unordered::Stale(next)))),
            names().prop_map(|name| Answer::Ordered(Ordered::Unknown(name))),
            namespaces().prop_map(|namespace| Answer::Ordered(Ordered::Unmovable(namespace))),
            namespaces().prop_map(|namespace| Answer::Ordered(Ordered::Unfit(namespace))),
            namespaces().prop_map(|namespace| Answer::Ordered(Ordered::Untrusting(namespace))),
            Just(Answer::Ordered(Ordered::Looped)),
            Just(Answer::Moves(Moves::default())),
            Just(Answer::Advanced(Advanced::Recorded)),
            any::<u64>().prop_map(|serial| Answer::Advanced(Advanced::Unknown(serial))),
            stages().prop_map(|stage| Answer::Advanced(Advanced::Settled(stage))),
            Just(Answer::Noted(Noted::Recorded)),
            any::<u64>().prop_map(|serial| Answer::Noted(Noted::Unknown(serial))),
            any::<u64>().prop_map(|round| Answer::Noted(Noted::Behind(round))),
        ]
    }

    /// Orders of a move to pages, signed by a key of their own.
    fn orders() -> impl Strategy<Value = Order> {
        (any::<u8>(), any::<u64>(), names()).prop_map(|(seed, serial, name)| {
            let given = Move::new(serial, name, Span::FULL, Destination::Medium(Medium::Pages));
            Order::sign(given, &signer(seed))
        })
    }

    /// Runs [`follow`] from `leader` against nodes that answer as
    /// `answers` says, and returns the answer and the nodes asked in turn.
    fn followed(leader: Option<u64>, answers: impl Fn(NodeId) -> Answer) -> (Answer, Vec<u64>) {
        let mut asked = Vec::new();
        let answer = follow(leader.map(NodeId::new), |node| {
            asked.push(node.get());
            std::future::ready(Ok(answers(node)))
        })
        .now_or_never()
        .unwrap()
        .unwrap();
        (answer, asked)
    }

    #[test]
    fn calls_follow_the_leader_each_node_names() {
        let (answer, asked) = followed(Some(1), |node| match node.get() {
            3 => Answer::Allocated(ShardId::new(7)),
            other => Answer::NotLeader(Some(NodeId::new(other.saturating_add(1)))),
        });
        assert_eq!(
            answer,
            Answer::Allocated(ShardId::new(7)),
            "the leader answers"
        );
        assert_eq!(asked, [1, 2, 3], "each hint followed");
    }

    #[test]
    fn calls_stop_where_no_leader_is_known() {
        let none = Answer::NotLeader(None);
        assert_eq!(
            followed(None, |_| Answer::Allocated(ShardId::new(7))),
            (none.clone(), vec![]),
            "no one to ask"
        );
        assert_eq!(
            followed(Some(1), |_| Answer::NotLeader(None)),
            (none, vec![1]),
            "no one named"
        );
        assert_eq!(
            followed(Some(1), |node| Answer::NotLeader(Some(node))),
            (Answer::NotLeader(Some(NodeId::new(1))), vec![1]),
            "names itself, and is not asked again"
        );
        let (_, asked) = followed(Some(1), |node| {
            Answer::NotLeader(Some(NodeId::new(node.get().saturating_add(1))))
        });
        assert_eq!(asked.len(), HOPS, "at most {HOPS} asks");
    }

    #[test]
    fn a_version_installed_by_calls_goes_over_the_one_before() {
        let meta = Alone::empty();
        let name = NamespaceName::default_name();
        let ask = |call: Call| {
            let meta = &meta;
            async move { Ok(super::answer(meta, &call).await) }
        };
        // It packs badly, so that one over it is worth it.
        let mut state = 1_u32;
        let mut body: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state.to_be_bytes()[0]
        })
        .take(1_000)
        .collect();
        let first = Digest::component(&body);
        for base in [None, Some(first)] {
            let version = Install::App {
                app: "shop".parse().unwrap(),
                body: body.clone(),
            };
            let ended = super::install_by(name.clone(), version, ask).now_or_never();
            assert!(matches!(ended, Some(Ok(Installing::Installed(_)))));
            let part = Call::Part(name.clone(), Digest::component(&body));
            let part = ask(part).now_or_never().unwrap().and_then(super::parted);
            assert_eq!(part.unwrap().unwrap().base(), base);
            body[0] ^= 1;
        }
    }

    #[test]
    fn a_part_is_there_or_not() {
        assert_eq!(Answer::decode(&[17, 0]), Ok(Answer::Parted(None)));
        assert_eq!(Answer::decode(&[17, 2]), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn unknown_tags_and_a_registry_out_of_order_are_rejected() {
        assert_eq!(Call::decode(&[21]), Err(DecodeError::Tag(21)), "call");
        assert_eq!(
            Call::decode(&[7, 1, 0, 0, 0, b'a', 4]),
            Err(DecodeError::Tag(4)),
            "durability"
        );
        assert_eq!(Answer::decode(&[18]), Err(DecodeError::Tag(18)), "answer");
        assert_eq!(
            Answer::decode(&[15, 9]),
            Err(DecodeError::Tag(9)),
            "installing"
        );
        assert_eq!(
            Answer::decode(&[16, 4]),
            Err(DecodeError::Tag(4)),
            "controlling"
        );
        assert_eq!(
            Call::decode(&[17, 1, 0, 0, 0, b'a', 1, 0, 0, 0, b'k']),
            Err(DecodeError::Invalid),
            "no controller's key"
        );
        assert_eq!(Answer::decode(&[13, 4]), Err(DecodeError::Tag(4)), "noted");
        assert_eq!(
            Call::decode(&[11, 0, 0, 0, 0, 0, 0, 0, 0, 4]),
            Err(DecodeError::Tag(4)),
            "stage"
        );
        assert_eq!(
            Answer::decode(&[12, 4]),
            Err(DecodeError::Tag(4)),
            "advanced"
        );
        assert_eq!(
            Answer::decode(&[9, 9]),
            Err(DecodeError::Tag(9)),
            "operating"
        );
        assert_eq!(
            Answer::decode(&[10, 10]),
            Err(DecodeError::Tag(10)),
            "ordered"
        );
        assert_eq!(
            Answer::decode(&[2, 9]),
            Err(DecodeError::Tag(9)),
            "reported"
        );
        assert_eq!(Answer::decode(&[4, 9]), Err(DecodeError::Tag(9)), "leader");
        assert_eq!(Answer::decode(&[6, 9]), Err(DecodeError::Tag(9)), "created");
        assert_eq!(Answer::decode(&[7, 9]), Err(DecodeError::Tag(9)), "mixing");
        assert_eq!(Answer::decode(&[8, 9]), Err(DecodeError::Tag(9)), "keeping");
        let mut twice = vec![4, 1, 0, 0, 0, b'a'];
        twice.extend_from_slice(&0_u64.to_le_bytes());
        twice.extend_from_slice(&2_u32.to_le_bytes());
        twice.extend_from_slice(&[7_u64.to_le_bytes(), 7_u64.to_le_bytes()].concat());
        assert_eq!(
            Call::decode(&twice),
            Err(DecodeError::Invalid),
            "a replica twice"
        );
        assert_eq!(
            Answer::decode(&[5, 1, 0, 0, 0, 0xFF]),
            Err(DecodeError::Invalid),
            "not utf-8"
        );
        assert_eq!(Call::decode(&[1, 0]), Err(DecodeError::Trailing), "call");
        let Answer::Registry(registry) = Answer::decode(&{
            let mut out = vec![3];
            registry(5, Vec::new(), Vec::new())
                .encode(&mut out)
                .unwrap();
            out
        })
        .unwrap() else {
            panic!("a registry");
        };
        assert_eq!(registry.next(), ShardId::new(5), "next");
        let mut placement = Vec::new();
        crate::Placement::new(oleaph_shard::Shard::first(), BTreeSet::new(), 0)
            .encode(&mut placement)
            .unwrap();
        let mut out = 5_u64.to_le_bytes().to_vec();
        out.extend_from_slice(&2_u32.to_le_bytes());
        for _ in 0..2 {
            put_bytes(&mut out, &placement).unwrap();
        }
        out.extend_from_slice(
            &[
                0_u32.to_le_bytes(),
                0_u32.to_le_bytes(),
                0_u32.to_le_bytes(),
            ]
            .concat(),
        );
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Err(DecodeError::Invalid),
            "the same shard twice"
        );
    }

    proptest! {
        #[test]
        fn calls_roundtrip(call in calls()) {
            prop_assert_eq!(Call::decode(&call.encode().unwrap()), Ok(call));
        }

        #[test]
        fn answers_roundtrip(answer in answers()) {
            prop_assert_eq!(Answer::decode(&answer.encode().unwrap()), Ok(answer));
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..48)) {
            drop(Call::decode(&bytes));
            drop(Answer::decode(&bytes));
        }
    }
}
