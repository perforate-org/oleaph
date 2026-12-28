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
//!        | 5 charter bytes(name) space u32 shard u64 nodes
//!        | 6 mix bytes(name) bytes(name) | 7 keep bytes(name) durability
//!        | 8 operate handover | 9 order order | 10 moves
//!        | 11 advance serial u64 stage | 12 note serial u64 flushed
//!        | 13 protect bytes(name) protection | 14 announce announcement
//!        | 19 deliver bytes(name) consignment
//!        | 20 part bytes(name) digest[32]
//!        | 15 install bytes(name) install | 16 spend spending
//!        | 17 control bytes(name) bytes(controllers)
//!        | 18 controllers bytes(name) | 21 enrol bytes(name) bytes(enrolling)
//!        | 22 publish bytes(name) publication
//!        | 23 standing bytes(name) publisher [u8; 16]
//!        | 24 history bytes(name) bytes(app)
//!        | 25 steer bytes(name) bytes(app) bytes(steering)
//! answer = 1 allocated u64 | 2 reported u8 | 3 registry registry
//!        | 4 not-leader option(u64) | 5 failed bytes(utf-8)
//!        | 6 created created | 7 mixing mixing | 8 keeping keeping
//!        | 9 operating operating | 10 ordered ordered | 11 moves moves
//!        | 12 advanced advanced | 13 noted noted | 14 protecting protecting
//!        | 15 installing installing | 16 controlling controlling
//!        | 17 parted option(bytes(part))
//!        | 18 enrolled enrolled | 19 published published
//!        | 20 standing (0 none | 1 some standing)
//!        | 21 history (0 none | 1 some bytes(history)) | 22 rolling rolling
//! nodes    = count u32 u64*, strictly ascending
//! reported = 1 recorded | 2 stale
//! created  = 1 founded shard | 2 taken bytes(space) | 3 spent
//! mixing   = 1 allowed low u32 high u32 | 2 alike | 3 unknown bytes(name)
//! keeping  = 1 kept bytes(space) durability | 2 unkept bytes(space)
//!          | 3 unknown bytes(name)
//! durability = 0 sync | 1 interval millis u64
//! protecting = 1 protected bytes(space) protection
//!            | 2 unprotected bytes(space) | 3 unknown bytes(name)
//! protection = 0 checksum | 1 signature
//! controlling = 1 controlled bytes(space) bytes(controllers)
//!             | 2 chartered bytes(space) | 3 unknown bytes(name)
//! operating  = 1 handed | 2 forged | 3 stale serial u64
//! ordered    = 1 recorded serial u64 | 2 forged | 3 stale next u64
//!            | 4 unoperated | 5 unknown bytes(name)
//!            | 6 unmovable bytes(space) | 7 unfit bytes(space)
//!            | 8 untrusting bytes(space) | 9 looped
//! stage      = 0 ordered | 1 moved landed u64 cleared u64 | 2 landed u64
//!            | 3 stopped
//! advanced   = 1 recorded | 2 unknown serial u64 | 3 settled stage
//! noted      = 1 recorded | 2 unknown serial u64 | 3 behind round u64
//! ```
//!
//! `placement`, `registry`, `shard`, `space`, `handover`, `order`,
//! `moves`, `flushed` and `announcement` are as [`Placement::encode`],
//! [`Registry::encode`], [`Shard::encode`], [`Space::encode`],
//! [`Handover::encode`], [`Order::encode`], [`Moves::encode`],
//! [`Flushed::encode`] and [`Announcement::encode`]
//! write them, `install` as [`Install::encode`] does and `spending` as
//! [`Spending::encode`] does; `controllers` are the text of
//! [`Controllers`], `enrolling` that of [`Enrolling`], `steering` that of [`Steering`] and `publishers` that
//! of [`Publishers`](crate::Publishers). `publication`, `published`, `standing`, `rolling` and
//! `installing` are as their own `encode` write them. An announce and a spend are answered as a
//! report is.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::str::FromStr;
use std::time::SystemTime;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Peer, Replicated};
use oleaph_crypto::VerifyingKey;
use oleaph_jobs::PublisherId;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{AppName, Digest, Install, Packed};
use oleaph_wal::Protection;

use crate::apps::Installing;
use crate::apps::Spending;
use crate::apps::bodies::Consignment;
use crate::apps::controllers::{Controllers, Controlling, Installer};
use crate::apps::history::History;
use crate::apps::publications::{Publication, Published, Standing, seconds};
use crate::apps::publishers::{Enrolled, Enrolling};
use crate::apps::rollouts::{Rolling, Steering};
use crate::client::{
    Created, Keeping, Mixing, allocate, announce, charter, control, controllers, create, deliver,
    enrol, enrol_as, history, install_as, keep, mix, part, protect, publish, registry, report,
    spend, standing, steer,
};
#[cfg(doc)]
use crate::moving::Flushed;
use crate::moving::operator::{Handover, Operating};
use crate::moving::{
    Advance, Advanced, Moves, Note, Noted, Order, Ordered, advance, moves, note, operate, order,
};
use crate::nodes::announcement::Announcement;
use crate::nodes::placement::{Placement, Reported};
use crate::registry::Registry;
use crate::space::durability::Durability;
use crate::space::mix::Mix;
use crate::space::signing::{self, Protecting};
use crate::space::{Space, SpaceName};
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
const ENROL: u8 = 21;
const PUBLISH: u8 = 22;
const STANDING: u8 = 23;
const HISTORY: u8 = 24;
const STEER: u8 = 25;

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
const ENROLLED: u8 = 18;
const PUBLISHED: u8 = 19;
const STANDS: u8 = 20;
const RECOUNTED: u8 = 21;
const ROLLING: u8 = 22;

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
    /// [`create`] a space.
    Create(Creation),
    /// Record the space a [`charter`] names.
    Charter(Chartered),
    /// Give the two spaces so called leave to [`mix`].
    Mix(SpaceName, SpaceName),
    /// [`keep`] the space so called as durably as this.
    Keep(SpaceName, Durability),
    /// [`install`](crate::install) this in the space so called.
    Install(SpaceName, Install),
    /// Install the version of an app this names in the space so called,
    /// once every part of its body is there.
    Deliver(SpaceName, Consignment),
    /// Read the part of this digest of the body of an app, for a version of
    /// one in the space so called.
    Part(SpaceName, Digest),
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
    /// [`protect`] the logs of the space so called as this says.
    Protect(SpaceName, Protection),
    /// [`announce`] what a node serves.
    Announce(Announcement),
    /// Record what a shard's apps [`spend`].
    Spend(Spending),
    /// Have these [`control`] the space so called.
    Control(SpaceName, Controllers),
    /// Read the [`controllers`] of the space so called.
    Controllers(SpaceName),
    /// [`enrol`] publishers of the space so called as this says.
    Enrol(SpaceName, Enrolling),
    /// Put the version this brings, whose job's token the node that asks
    /// checked, in place in the space so called.
    Publish(SpaceName, Publication),
    /// Read how the publisher with this number of the space so called stands.
    Standing(SpaceName, PublisherId),
    /// Read the changes of the versions of an app in the space so called.
    History(SpaceName, AppName),
    /// [`steer`] a version of an app in the space so called as this says.
    Steer(SpaceName, AppName, Steering),
}

/// What [`create`] is asked to make: a crash fault tolerant space's
/// name, and where its first shard is to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creation {
    name: SpaceName,
    replicas: BTreeSet<NodeId>,
    membership: u64,
}

impl Creation {
    /// A space called `name`, whose first shard is on `replicas` at
    /// membership `membership`.
    #[must_use]
    pub const fn new(name: SpaceName, replicas: BTreeSet<NodeId>, membership: u64) -> Self {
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
        let name = SpaceName::from_bytes(reader.bytes()?)?;
        let membership = reader.read()?;
        Ok(Self::new(name, read_nodes(reader)?, membership))
    }
}

/// What [`charter`] is asked to record: a Byzantine fault tolerant
/// space as its committee's charter names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chartered {
    name: SpaceName,
    space: SpaceId,
    shard: ShardId,
    members: BTreeSet<NodeId>,
}

impl Chartered {
    /// The space called `name`, with id `space`, whose one shard
    /// `shard` the committee of `members` decides.
    #[must_use]
    pub const fn new(
        name: SpaceName,
        space: SpaceId,
        shard: ShardId,
        members: BTreeSet<NodeId>,
    ) -> Self {
        Self {
            name,
            space,
            shard,
            members,
        }
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &SpaceName {
        &self.name
    }

    /// Writes it as the module documentation lays a charter call out,
    /// after its tag.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.name.as_str().as_bytes())?;
        out.extend_from_slice(&self.space.get().to_le_bytes());
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        put_nodes(out, &self.members)
    }

    /// Reads what [`Chartered::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let name = SpaceName::from_bytes(reader.bytes()?)?;
        let space = SpaceId::new(reader.read()?);
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(name, space, shard, read_nodes(reader)?))
    }
}

/// Appends an [`Answer::Created`].
fn put_created(out: &mut Vec<u8>, created: &Created) -> io::Result<()> {
    match created {
        Created::Founded(shard) => {
            out.extend_from_slice(&[CREATED, FOUNDED]);
            shard.encode(out)
        }
        Created::Taken(space) => {
            out.extend_from_slice(&[CREATED, TAKEN]);
            space.put(out)
        }
        Created::Spent => {
            out.extend_from_slice(&[CREATED, SPENT]);
            Ok(())
        }
    }
}

/// Writes `tag` and `bytes(name)`, which the calls about one space begin with.
fn put_named(out: &mut Vec<u8>, tag: u8, name: &SpaceName) -> io::Result<()> {
    out.push(tag);
    put_bytes(out, name.as_str().as_bytes())
}

/// Writes what [`Call::Keep`] did, tagged.
fn put_keeping(out: &mut Vec<u8>, keeping: &Keeping) -> io::Result<()> {
    match keeping {
        Keeping::Kept(space, durability) => {
            out.extend_from_slice(&[KEEPING, KEPT]);
            space.put(out)?;
            durability.encode(out);
        }
        Keeping::Unkept(space) => {
            out.extend_from_slice(&[KEEPING, UNKEPT]);
            space.put(out)?;
        }
        Keeping::Unknown(name) => {
            out.extend_from_slice(&[KEEPING, UNKNOWN]);
            put_bytes(out, name.as_str().as_bytes())?;
        }
    }
    Ok(())
}

/// Writes what [`Call::History`] found, tagged.
fn put_history(out: &mut Vec<u8>, history: Option<&History>) -> io::Result<()> {
    let Some(history) = history else {
        out.extend_from_slice(&[RECOUNTED, NONE]);
        return Ok(());
    };
    out.extend_from_slice(&[RECOUNTED, SOME]);
    put_bytes(out, history.to_string().as_bytes())
}

/// Reads `bytes(…)` of what has a text form.
fn read_text<T: FromStr>(reader: &mut Reader<'_>) -> std::result::Result<T, DecodeError> {
    std::str::from_utf8(reader.bytes()?)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)
}

/// Writes `nodes` as the module documentation lays `nodes` out.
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
    /// What [`enrol`] did.
    Enrolled(Enrolled),
    /// What [`Call::Publish`] did.
    Published(Published),
    /// What [`Call::History`] read, if there is such a space and whoever asked
    /// may install apps there.
    History(Option<History>),
    /// What [`steer`] did.
    Rolling(Rolling),
    /// The publisher [`Call::Standing`] read, if it is one.
    Standing(Option<Standing>),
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
                put_named(&mut out, KEEP, name)?;
                durability.encode(&mut out);
            }
            Self::Protect(name, protection) => {
                put_named(&mut out, PROTECT, name)?;
                signing::encode(*protection, &mut out);
            }
            Self::Install(name, install) => {
                put_named(&mut out, INSTALL, name)?;
                install.encode(&mut out).map_err(io::Error::other)?;
            }
            Self::Deliver(name, consignment) => {
                put_named(&mut out, DELIVER, name)?;
                consignment.encode(&mut out)?;
            }
            Self::Part(name, digest) => {
                put_named(&mut out, PART, name)?;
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
                put_named(&mut out, CONTROL, name)?;
                put_bytes(&mut out, controllers.to_string().as_bytes())?;
            }
            Self::Enrol(name, enrolling) => {
                put_named(&mut out, ENROL, name)?;
                put_bytes(&mut out, enrolling.to_string().as_bytes())?;
            }
            Self::Publish(name, publication) => {
                put_named(&mut out, PUBLISH, name)?;
                publication.encode(&mut out)?;
            }
            Self::Standing(name, id) => {
                put_named(&mut out, STANDING, name)?;
                out.extend_from_slice(id.as_bytes());
            }
            Self::History(name, app) => {
                put_named(&mut out, HISTORY, name)?;
                put_bytes(&mut out, app.as_str().as_bytes())?;
            }
            Self::Steer(name, app, steering) => {
                put_named(&mut out, STEER, name)?;
                put_bytes(&mut out, app.as_str().as_bytes())?;
                put_bytes(&mut out, steering.to_string().as_bytes())?;
            }
            Self::Controllers(name) => {
                put_named(&mut out, CONTROLLERS, name)?;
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
                SpaceName::from_bytes(reader.bytes()?)?,
                SpaceName::from_bytes(reader.bytes()?)?,
            ),
            KEEP => Self::Keep(
                SpaceName::from_bytes(reader.bytes()?)?,
                Durability::decode(&mut reader)?,
            ),
            PROTECT => Self::Protect(
                SpaceName::from_bytes(reader.bytes()?)?,
                signing::decode(&mut reader)?,
            ),
            INSTALL => Self::Install(
                SpaceName::from_bytes(reader.bytes()?)?,
                Install::decode(&mut reader)?,
            ),
            DELIVER => Self::Deliver(
                SpaceName::from_bytes(reader.bytes()?)?,
                Consignment::decode(&mut reader)?,
            ),
            PART => Self::Part(
                SpaceName::from_bytes(reader.bytes()?)?,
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
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
            ),
            ENROL => Self::Enrol(
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
            ),
            PUBLISH => Self::Publish(
                SpaceName::from_bytes(reader.bytes()?)?,
                Publication::decode(&mut reader)?,
            ),
            STANDING => Self::Standing(
                SpaceName::from_bytes(reader.bytes()?)?,
                PublisherId::new(reader.read()?),
            ),
            HISTORY => Self::History(
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
            ),
            STEER => Self::Steer(
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
                read_text(&mut reader)?,
            ),
            CONTROLLERS => Self::Controllers(SpaceName::from_bytes(reader.bytes()?)?),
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
            Self::Created(created) => put_created(&mut out, created)?,
            Self::Mixing(Mixing::Allowed(mix)) => {
                out.extend_from_slice(&[MIXING, ALLOWED]);
                mix.encode(&mut out);
            }
            Self::Mixing(Mixing::Alike) => out.extend_from_slice(&[MIXING, ALIKE]),
            Self::Mixing(Mixing::Unknown(name)) => {
                out.extend_from_slice(&[MIXING, UNKNOWN]);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
            Self::Keeping(keeping) => put_keeping(&mut out, keeping)?,
            Self::Protecting(protecting) => {
                out.push(PROTECTING);
                protecting.encode(&mut out)?;
            }
            Self::Installing(installing) => {
                out.push(INSTALLING);
                installing.encode(&mut out)?;
            }
            Self::Controlling(controlling) => {
                out.push(CONTROLLING);
                controlling.encode(&mut out)?;
            }
            Self::Parted(None) => out.extend_from_slice(&[PARTED, NONE]),
            Self::Parted(Some(part)) => {
                out.extend_from_slice(&[PARTED, SOME]);
                put_bytes(&mut out, part.bytes())?;
            }
            Self::Enrolled(enrolled) => {
                out.push(ENROLLED);
                enrolled.encode(&mut out)?;
            }
            Self::Published(published) => {
                out.push(PUBLISHED);
                published.encode(&mut out)?;
            }
            Self::Standing(None) => out.extend_from_slice(&[STANDS, NONE]),
            Self::Standing(Some(standing)) => {
                out.extend_from_slice(&[STANDS, SOME]);
                standing.encode(&mut out)?;
            }
            Self::History(history) => put_history(&mut out, history.as_ref())?,
            Self::Rolling(rolling) => {
                out.push(ROLLING);
                rolling.encode(&mut out)?;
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
                TAKEN => Created::Taken(Space::decode(reader.bytes()?)?),
                SPENT => Created::Spent,
                other => return Err(DecodeError::Tag(other)),
            }),
            MIXING => Self::Mixing(match reader.read::<u8>()? {
                ALLOWED => Mixing::Allowed(Mix::decode(&mut reader)?),
                ALIKE => Mixing::Alike,
                UNKNOWN => Mixing::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            KEEPING => Self::Keeping(match reader.read::<u8>()? {
                KEPT => Keeping::Kept(
                    Space::decode(reader.bytes()?)?,
                    Durability::decode(&mut reader)?,
                ),
                UNKEPT => Keeping::Unkept(Space::decode(reader.bytes()?)?),
                UNKNOWN => Keeping::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            PROTECTING => Self::Protecting(Protecting::decode(&mut reader)?),
            INSTALLING => Self::Installing(Installing::decode(&mut reader)?),
            CONTROLLING => Self::Controlling(Controlling::decode(&mut reader)?),
            PARTED => Self::Parted(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Packed::kept(reader.bytes()?)),
                other => return Err(DecodeError::Tag(other)),
            }),
            ENROLLED => Self::Enrolled(Enrolled::decode(&mut reader)?),
            PUBLISHED => Self::Published(Published::decode(&mut reader)?),
            STANDS => Self::Standing(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Standing::decode(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            RECOUNTED => Self::History(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(read_text(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
            ROLLING => Self::Rolling(Rolling::decode(&mut reader)?),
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
            chartered.space,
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
        Call::Deliver(name, sent) => deliver(
            meta,
            name,
            sent,
            (Installer::Operator, seconds(SystemTime::now())),
        )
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
        Call::Enrol(name, enrolling) => enrol(meta, name, enrolling).await.map(Answer::Enrolled),
        Call::Publish(name, publication) => {
            publish(meta, name, publication, seconds(SystemTime::now()))
                .await
                .map(Answer::Published)
        }
        Call::Standing(name, id) => standing(meta, name, *id).await.map(Answer::Standing),
        Call::History(name, app) => history(meta, (name, app), Installer::Operator)
            .await
            .map(Answer::History),
        Call::Steer(name, app, steering) => {
            let by = (Installer::Operator, seconds(SystemTime::now()));
            let steered = steer(meta, (name, app), steering, by).await;
            steered.map(Answer::Rolling)
        }
    };
    settled(answered)
}

/// Runs `call` as [`answer`] does, for whoever joined with `key`.
///
/// `None` when it is not a client's to ask. A client reads who controls a
/// space, and has it install what a controller may, enrols its publishers,
/// reads the history of its apps, and steers their versions that are on their
/// way, if `key` is one's.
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
        let by = (Installer::Client(key), seconds(SystemTime::now()));
        let installed = deliver(meta, name, sent, by).await;
        return Some(settled(installed.map(Answer::Installing)));
    }
    if let Call::Enrol(name, enrolling) = call {
        let enrolled = enrol_as(meta, name, enrolling, Installer::Client(key)).await;
        return Some(settled(enrolled.map(Answer::Enrolled)));
    }
    if let Call::Part(name, digest) = call {
        let found = part(meta, name, *digest, Installer::Client(key)).await;
        return Some(settled(found.map(Answer::Parted)));
    }
    if let Call::History(name, app) = call {
        let told = history(meta, (name, app), Installer::Client(key)).await;
        return Some(settled(told.map(Answer::History)));
    }
    if let Call::Steer(name, app, steering) = call {
        let by = (Installer::Client(key), seconds(SystemTime::now()));
        let steered = steer(meta, (name, app), steering, by).await;
        return Some(settled(steered.map(Answer::Rolling)));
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
    pub async fn mix(&self, one: SpaceName, other: SpaceName) -> Result<Mixing> {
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
    pub async fn keep(&self, name: SpaceName, durability: Durability) -> Result<Keeping> {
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
    pub async fn install(&self, name: SpaceName, install: Install) -> Result<Installing> {
        install_by(name, install, |call| self.call(call)).await
    }

    /// [`control`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`control`], and as [`Meta::call`].
    pub async fn control(&self, name: SpaceName, them: Controllers) -> Result<Controlling> {
        controlling(self.call(Call::Control(name, them)).await?)
    }

    /// [`controllers`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`controllers`], and as [`Meta::call`].
    pub async fn controllers(&self, name: SpaceName) -> Result<Controlling> {
        controlling(self.call(Call::Controllers(name)).await?)
    }

    /// [`protect`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`protect`], and as [`Meta::call`].
    pub async fn protect(&self, name: SpaceName, protection: Protection) -> Result<Protecting> {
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

    /// Runs `call`, which makes a space, and returns what it made.
    /// [`enrol`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`enrol`], and as [`Meta::call`].
    pub async fn enrol(&self, name: SpaceName, enrolling: Enrolling) -> Result<Enrolled> {
        enrolled(self.call(Call::Enrol(name, enrolling)).await?)
    }

    /// Has the version that `publication` brings put in place in the space
    /// called `name`, by the meta shard's leader. Asking twice changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// As [`install`](crate::install), and as [`Meta::call`].
    pub async fn publish(&self, name: SpaceName, publication: Publication) -> Result<Published> {
        let answer = self.call(Call::Publish(name, publication)).await?;
        let Answer::Published(published) = answer else {
            return Err(unanswered(answer));
        };
        Ok(published)
    }

    /// The publisher with the number `id` of the space called `name` as it
    /// stands, if it is one, as the meta shard's leader reads it.
    ///
    /// # Errors
    ///
    /// As [`controllers`], and as [`Meta::call`].
    pub async fn standing(&self, name: SpaceName, id: PublisherId) -> Result<Option<Standing>> {
        let answer = self.call(Call::Standing(name, id)).await?;
        let Answer::Standing(standing) = answer else {
            return Err(unanswered(answer));
        };
        Ok(standing)
    }

    /// The changes of the versions of `app` in the space called `name`, the
    /// newest first, as the meta shard's leader records them: none when there is
    /// no such space, or a committee keeps it.
    ///
    /// # Errors
    ///
    /// As [`controllers`], and as [`Meta::call`].
    pub async fn history(&self, name: SpaceName, app: AppName) -> Result<Option<History>> {
        told(self.call(Call::History(name, app)).await?)
    }

    /// Does with the version of `app` in the space called `name` that is on its
    /// way to everybody what `steering` says, on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`controllers`], and as [`Meta::call`].
    pub async fn steer(
        &self,
        name: SpaceName,
        app: AppName,
        steering: Steering,
    ) -> Result<Rolling> {
        rolling(self.call(Call::Steer(name, app, steering)).await?)
    }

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

/// Has the space called `name` install `install` by the calls `ask` runs
/// where the meta shard leads: the body of an app goes in the parts the
/// records lack.
async fn install_by<F>(
    name: SpaceName,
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
        return Consignment::deliver(version, send, fetch).await;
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

/// Who controls a space, as `answer` says.
fn controlling(answer: Answer) -> Result<Controlling> {
    let Answer::Controlling(controlling) = answer else {
        return Err(unanswered(answer));
    };
    Ok(controlling)
}

/// What became of a space's publishers, as `answer` says.
fn enrolled(answer: Answer) -> Result<Enrolled> {
    let Answer::Enrolled(enrolled) = answer else {
        return Err(unanswered(answer));
    };
    Ok(enrolled)
}

/// The history of an app, as `answer` says.
fn told(answer: Answer) -> Result<Option<History>> {
    let Answer::History(history) = answer else {
        return Err(unanswered(answer));
    };
    Ok(history)
}

/// What became of a version on its way, as `answer` says.
fn rolling(answer: Answer) -> Result<Rolling> {
    let Answer::Rolling(rolling) = answer else {
        return Err(unanswered(answer));
    };
    Ok(rolling)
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

    /// Has the space called `name` install `install`, as a controller.
    /// It first finds the leader by a small question, so that an app's
    /// body travels once.
    ///
    /// # Errors
    ///
    /// [`MetaError::Unreachable`] or [`MetaError::NoLeader`] when no node
    /// it knows leads it to the leader, and as [`install`](crate::install).
    pub async fn install(&self, name: SpaceName, install: Install) -> Result<Installing> {
        let (leader, found) = self.found(&Call::Controllers(name.clone())).await?;
        match found {
            Controlling::Controlled(..) => {}
            Controlling::Chartered(space) => return Ok(Installing::Uninstalled(space)),
            Controlling::Unknown(unknown) => return Ok(Installing::Unknown(unknown)),
        }
        install_by(name, install, |call| async move {
            follow(Some(leader), |node| self.ask_on(node, &call)).await
        })
        .await
    }

    /// Does what `enrolling` says to the publishers of the space called
    /// `name`, as a controller.
    ///
    /// # Errors
    ///
    /// As [`Outside::install`].
    pub async fn enrol(&self, name: SpaceName, enrolling: Enrolling) -> Result<Enrolled> {
        let (leader, _found) = self.found(&Call::Controllers(name.clone())).await?;
        let call = Call::Enrol(name, enrolling);
        enrolled(follow(Some(leader), |node| self.ask_on(node, &call)).await?)
    }

    /// As [`Meta::history`], as a controller: none when it is none of the
    /// space called `name` either.
    ///
    /// # Errors
    ///
    /// As [`Outside::install`].
    pub async fn history(&self, name: SpaceName, app: AppName) -> Result<Option<History>> {
        let (leader, _found) = self.found(&Call::Controllers(name.clone())).await?;
        let call = Call::History(name, app);
        told(follow(Some(leader), |node| self.ask_on(node, &call)).await?)
    }

    /// As [`Meta::steer`], as a controller.
    ///
    /// # Errors
    ///
    /// As [`Outside::install`].
    pub async fn steer(
        &self,
        name: SpaceName,
        app: AppName,
        steering: Steering,
    ) -> Result<Rolling> {
        let (leader, _found) = self.found(&Call::Controllers(name.clone())).await?;
        let call = Call::Steer(name, app, steering);
        rolling(follow(Some(leader), |node| self.ask_on(node, &call)).await?)
    }

    /// What `question` finds of who controls a space, and the leader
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
        | Answer::Enrolled(_)
        | Answer::Published(_)
        | Answer::Standing(_)
        | Answer::History(_)
        | Answer::Rolling(_)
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

    use oleaph_shard::SpaceId;

    use super::{Answer, Call, Chartered, Creation, HOPS, follow};
    use oleaph_storage::{AppName, Digest, Install, Packed, ParcelDigest, Span, Spent, Writers};

    use crate::SpaceName;
    use crate::alone::Alone;
    use crate::apps::{Day, Spending};

    use oleaph_jobs::PublisherId;

    use crate::apps::Installing;
    use crate::apps::controllers::Controllers;
    use crate::apps::controllers::Controlling;
    use crate::apps::publications::tests::publications;
    use crate::apps::publications::{Published, Standing};
    use crate::apps::publishers::Enrolled;
    use crate::client::{Created, Keeping, Mixing};
    use crate::moving::operator::tests::{operator, signer};
    use crate::moving::operator::{Handover, Operating, Unhanded};
    use crate::moving::tests::stages;
    use crate::moving::{
        Advance, Advanced, Destination, Flushed, Mark, Medium, Move, Moves, Note, Noted, Order,
        Ordered, Unordered,
    };
    use crate::nodes::announcement::tests::announcements;
    use crate::nodes::announcement::tests::gateways;
    use crate::nodes::placement::Reported;
    use crate::nodes::placement::tests::{placements, shards};
    use crate::registry::Registry;
    use crate::space::durability::tests::durabilities;
    use crate::space::mix::tests::mixes;
    use crate::space::signing::Protecting;
    use crate::space::signing::tests::protections;
    use crate::space::tests::{names, spaces};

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
        // No spaces, mixes, durabilities, signers, apps, guarded
        // spaces, fuels, fuels of reads, heaps, bodies, destinations, searchable
        // spaces, grants
        // spending, or stand-ins.
        out.extend_from_slice(&[0; 64]);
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
            .prop_map(|(name, space, shard, members)| {
                let members = members.into_iter().map(NodeId::new).collect();
                Chartered::new(name, SpaceId::new(space), ShardId::new(shard), members)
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
            .prop_map(|(space, shard, day, apps)| {
                let apps = apps
                    .into_iter()
                    .map(|(name, fuel, stored)| {
                        let app = name.parse::<AppName>().expect("a name");
                        (app, Spent::new(fuel, stored))
                    })
                    .collect::<Vec<_>>();
                Spending::new(
                    (SpaceId::new(space), ShardId::new(shard)),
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
            (names(), crate::apps::publishers::tests::enrollings())
                .prop_map(|(name, enrolling)| Call::Enrol(name, enrolling)),
            (names(), publications()).prop_map(|(name, sent)| Call::Publish(name, sent)),
            (names(), "[a-z]{1,8}")
                .prop_map(|(name, app)| Call::History(name, app.parse().unwrap())),
            (
                names(),
                "[a-z]{1,8}",
                crate::apps::rollouts::tests::steerings()
            )
                .prop_map(|(name, app, steering)| {
                    Call::Steer(name, app.parse().unwrap(), steering)
                }),
            (names(), any::<[u8; 16]>())
                .prop_map(|(name, id)| Call::Standing(name, PublisherId::new(id))),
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
            spaces().prop_map(|space| Answer::Created(Created::Taken(space))),
            Just(Answer::Created(Created::Spent)),
            mixes().prop_map(|mix| Answer::Mixing(Mixing::Allowed(mix))),
            Just(Answer::Mixing(Mixing::Alike)),
            names().prop_map(|name| Answer::Mixing(Mixing::Unknown(name))),
            (spaces(), durabilities()).prop_map(|(space, durability)| {
                Answer::Keeping(Keeping::Kept(space, durability))
            }),
            spaces().prop_map(|space| Answer::Keeping(Keeping::Unkept(space))),
            names().prop_map(|name| Answer::Keeping(Keeping::Unknown(name))),
            (spaces(), protections()).prop_map(|(space, protection)| {
                Answer::Protecting(Protecting::Protected(space, protection))
            }),
            spaces().prop_map(|space| Answer::Protecting(Protecting::Unprotected(space))),
            names().prop_map(|name| Answer::Protecting(Protecting::Unknown(name))),
            spaces().prop_map(|space| Answer::Installing(Installing::Installed(space))),
            spaces().prop_map(|space| Answer::Installing(Installing::Uninstalled(space))),
            names().prop_map(|name| Answer::Installing(Installing::Unknown(name))),
            spaces().prop_map(|space| Answer::Installing(Installing::Uncontrolled(space))),
            spaces().prop_map(|space| Answer::Installing(Installing::Reserved(space))),
            spaces().prop_map(|space| Answer::Installing(Installing::Unkept(space))),
            spaces().prop_map(|space| Answer::Installing(Installing::Lent(space))),
            crate::apps::bodies::tests::lacked()
                .prop_map(|parts| Answer::Installing(Installing::Lacking(parts))),
            Just(Answer::Parted(None)),
            proptest::collection::vec(any::<u8>(), 0..8)
                .prop_map(|part| Answer::Parted(Some(Packed::kept(&part)))),
            (spaces(), controllers()).prop_map(|(space, them)| {
                Answer::Controlling(Controlling::Controlled(space, them))
            }),
            spaces().prop_map(|space| Answer::Controlling(Controlling::Chartered(space))),
            names().prop_map(|name| Answer::Controlling(Controlling::Unknown(name))),
            (spaces(), crate::apps::publishers::tests::publishers())
                .prop_map(|(space, them)| Answer::Enrolled(Enrolled::Enrolled(space, them))),
            spaces().prop_map(|space| Answer::Enrolled(Enrolled::Taken(space))),
            spaces().prop_map(|space| {
                Answer::Published(Published::Installing(Installing::Installed(space)))
            }),
            Just(Answer::Published(Published::Struck)),
            Just(Answer::Published(Published::Expired)),
            any::<u64>().prop_map(|turn| Answer::Published(Published::Overtaken(turn))),
            Just(Answer::Standing(None)),
            proptest::option::of(crate::apps::history::tests::histories())
                .prop_map(Answer::History),
            crate::apps::rollouts::tests::rollings(spaces(), names()).prop_map(Answer::Rolling),
            (crate::apps::publishers::tests::enrolments(), any::<u64>())
                .prop_map(|(of, turn)| Answer::Standing(Some(Standing::new(of, turn)))),
            spaces().prop_map(|space| Answer::Enrolled(Enrolled::Uncontrolled(space))),
            spaces().prop_map(|space| Answer::Enrolled(Enrolled::Unrecorded(space))),
            names().prop_map(|name| Answer::Enrolled(Enrolled::Unknown(name))),
            (spaces(), ".{0,8}").prop_map(|(space, says)| Answer::Installing(
                Installing::Unadmitted(space, oleaph_storage::Unadmitted::Unfit(says))
            )),
            spaces().prop_map(|space| Answer::Installing(Installing::Unadmitted(
                space,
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
            spaces().prop_map(|space| Answer::Ordered(Ordered::Unmovable(space))),
            spaces().prop_map(|space| Answer::Ordered(Ordered::Unfit(space))),
            spaces().prop_map(|space| Answer::Ordered(Ordered::Untrusting(space))),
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
        let name = SpaceName::default_name();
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
        assert_eq!(
            Answer::decode(&[21, 2]),
            Err(DecodeError::Tag(2)),
            "history"
        );
    }

    #[test]
    fn unknown_tags_and_a_registry_out_of_order_are_rejected() {
        assert_eq!(Call::decode(&[26]), Err(DecodeError::Tag(26)), "call");
        assert_eq!(
            Call::decode(&[7, 1, 0, 0, 0, b'a', 4]),
            Err(DecodeError::Tag(4)),
            "durability"
        );
        assert_eq!(Answer::decode(&[23]), Err(DecodeError::Tag(23)), "answer");
        assert_eq!(
            Answer::decode(&[15, 10]),
            Err(DecodeError::Tag(10)),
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
