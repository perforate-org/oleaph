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
//!        | 24 history bytes(name) bytes(app) | 25 started started
//!        | 26 progress bytes(name) bytes(app) | 27 looked looked
//!        | 28 migration bytes(name) bytes(app)
//! answer = 1 allocated u64 | 2 reported u8 | 3 registry registry
//!        | 4 not-leader option(u64) | 5 failed bytes(utf-8)
//!        | 6 created created | 7 mixing mixing | 8 keeping keeping
//!        | 9 operating operating | 10 ordered ordered | 11 moves moves
//!        | 12 advanced advanced | 13 noted noted | 14 protecting protecting
//!        | 15 installing installing | 16 controlling controlling
//!        | 17 parted option(bytes(part))
//!        | 18 enrolled enrolled | 19 published published
//!        | 20 standing (0 none | 1 some standing)
//!        | 21 history (0 none | 1 some bytes(history)) | 22 progress progress
//!        | 23 migration (0 none | 1 some migration)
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
//! [`Controllers`], `enrolling` that of [`Enrolling`] and `publishers` that
//! of [`Publishers`](crate::Publishers). `publication`, `published`, `standing`,
//! `started`, `progress`, `looked`, `migration` and `installing` are as their own `encode` write them. An
//! announce, a spend, a looked and a started are answered as a report is.

pub(crate) mod client;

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

use self::client::{
    Created, Keeping, Mixing, allocate, announce, charter, control, controllers, create, deliver,
    enrol, enrol_as, history, install_as, keep, looked, migration, mix, part, progress, protect,
    publish, registry, report, spend, standing, started,
};
use crate::apps::Installing;
use crate::apps::Spending;
use crate::apps::bodies::Consignment;
use crate::apps::controllers::{Controllers, Controlling, Installer};
use crate::apps::data::Migration;
use crate::apps::data::looked::Looked;
use crate::apps::history::History;
use crate::apps::publications::{Publication, Published, Standing, seconds};
use crate::apps::publishers::{Enrolled, Enrolling};
use crate::apps::starting::{Progress, Started};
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
const STARTED: u8 = 25;
const PROGRESS: u8 = 26;
const LOOKED: u8 = 27;
const MIGRATION: u8 = 28;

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
const PROGRESSED: u8 = 22;
const MIGRATING: u8 = 23;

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
    /// Read how far the first install of the app of this name in the space so
    /// called is.
    Progress(SpaceName, AppName),
    /// Read how far the app of this name in the space so called is with the data
    /// it keeps.
    Migration(SpaceName, AppName),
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
    /// Record what came of setting an app up: [`started`].
    Started(Started),
    /// Record how far a shard is with the data of an app: [`looked`].
    Looked(Looked),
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

/// Appends an [`Answer::Mixing`].
fn put_mixing(out: &mut Vec<u8>, mixing: &Mixing) -> io::Result<()> {
    out.push(MIXING);
    match mixing {
        Mixing::Allowed(mix) => {
            out.push(ALLOWED);
            mix.encode(out);
        }
        Mixing::Alike => out.push(ALIKE),
        Mixing::Unknown(name) => put_named(out, UNKNOWN, name)?,
    }
    Ok(())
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
    /// The publisher [`Call::Standing`] read, if it is one.
    Standing(Option<Standing>),
    /// What [`Call::Progress`] read.
    Progress(Progress),
    /// What [`Call::Migration`] read: nothing of an app that is not there.
    Migration(Option<Migration>),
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
            Self::Progress(name, app) => {
                put_named(&mut out, PROGRESS, name)?;
                put_bytes(&mut out, app.as_str().as_bytes())?;
            }
            Self::Migration(name, app) => {
                put_named(&mut out, MIGRATION, name)?;
                put_bytes(&mut out, app.as_str().as_bytes())?;
            }
            Self::Looked(looked) => {
                out.push(LOOKED);
                looked.encode(&mut out)?;
            }
            Self::Started(started) => {
                out.push(STARTED);
                started.encode(&mut out)?;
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
            Self::Controllers(name) => put_named(&mut out, CONTROLLERS, name)?,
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
            STARTED => Self::Started(Started::decode(&mut reader)?),
            LOOKED => Self::Looked(Looked::decode(&mut reader)?),
            MIGRATION => Self::Migration(
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
            ),
            PROGRESS => Self::Progress(
                SpaceName::from_bytes(reader.bytes()?)?,
                read_text(&mut reader)?,
            ),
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
            Self::Mixing(mixing) => put_mixing(&mut out, mixing)?,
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
            Self::Progress(progress) => {
                out.push(PROGRESSED);
                progress.encode(&mut out)?;
            }
            Self::Migration(None) => out.extend_from_slice(&[MIGRATING, NONE]),
            Self::Migration(Some(migration)) => {
                out.extend_from_slice(&[MIGRATING, SOME]);
                migration.encode(&mut out)?;
            }
            Self::Standing(None) => out.extend_from_slice(&[STANDS, NONE]),
            Self::Standing(Some(standing)) => {
                out.extend_from_slice(&[STANDS, SOME]);
                standing.encode(&mut out)?;
            }
            Self::History(history) => put_history(&mut out, history.as_ref())?,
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
            PROGRESSED => Self::Progress(Progress::decode(&mut reader)?),
            MIGRATING => Self::Migration(match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(Migration::decode(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            }),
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
        Call::Install(name, install) => client::install(meta, name, install)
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
        Call::Progress(name, app) => progress(meta, name, app, Installer::Operator)
            .await
            .map(Answer::Progress),
        Call::Started(given) => started(meta, given).await.map(Answer::Reported),
        Call::Looked(given) => looked(meta, given).await.map(Answer::Reported),
        Call::Migration(name, app) => migration(meta, name, app, Installer::Operator)
            .await
            .map(Answer::Migration),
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
    };
    settled(answered)
}

/// Runs `call` as [`answer`] does, for whoever joined with `key`.
///
/// `None` when it is not a client's to ask. A client reads who controls a
/// space, and has it install what a controller may, enrols its publishers, and
/// reads the history of its apps, if `key` is one's.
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
    if let Call::Progress(name, app) = call {
        let found = progress(meta, name, app, Installer::Client(key)).await;
        return Some(settled(found.map(Answer::Progress)));
    }
    if let Call::Migration(name, app) = call {
        let found = migration(meta, name, app, Installer::Client(key)).await;
        return Some(settled(found.map(Answer::Migration)));
    }
    if let Call::History(name, app) = call {
        let told = history(meta, (name, app), Installer::Client(key)).await;
        return Some(settled(told.map(Answer::History)));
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

    /// [`started`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`started`], and as [`Meta::call`].
    pub async fn started(&self, given: Started) -> Result<Reported> {
        let answer = self.call(Call::Started(given)).await?;
        let Answer::Reported(reported) = answer else {
            return Err(unanswered(answer));
        };
        Ok(reported)
    }

    /// [`looked`] on the meta shard's leader.
    ///
    /// # Errors
    ///
    /// As [`looked`], and as [`Meta::call`].
    pub async fn looked(&self, given: Looked) -> Result<Reported> {
        let answer = self.call(Call::Looked(given)).await?;
        let Answer::Reported(reported) = answer else {
            return Err(unanswered(answer));
        };
        Ok(reported)
    }

    /// How far `app` in the space called `name` is with the data it keeps:
    /// nothing of one that is not there.
    ///
    /// # Errors
    ///
    /// As [`Meta::call`].
    pub async fn migration(&self, name: SpaceName, app: AppName) -> Result<Option<Migration>> {
        migrating(self.call(Call::Migration(name, app)).await?)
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

    /// How far the first install of `app` in the space called `name` is, for a
    /// controller to know.
    ///
    /// # Errors
    ///
    /// As [`Outside::install`].
    pub async fn progress(&self, name: SpaceName, app: AppName) -> Result<Progress> {
        let (leader, _found) = self.found(&Call::Controllers(name.clone())).await?;
        let call = Call::Progress(name, app);
        let answer = follow(Some(leader), |node| self.ask_on(node, &call)).await?;
        let Answer::Progress(progress) = answer else {
            return Err(unanswered(answer));
        };
        Ok(progress)
    }

    /// As [`Meta::migration`], as a controller: nothing when it is none of the
    /// space called `name` either.
    ///
    /// # Errors
    ///
    /// As [`Outside::install`].
    pub async fn migration(&self, name: SpaceName, app: AppName) -> Result<Option<Migration>> {
        let (leader, _found) = self.found(&Call::Controllers(name.clone())).await?;
        let call = Call::Migration(name, app);
        migrating(follow(Some(leader), |node| self.ask_on(node, &call)).await?)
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

/// What an answer tells of an app's data.
fn migrating(answer: Answer) -> Result<Option<Migration>> {
    let Answer::Migration(migration) = answer else {
        return Err(unanswered(answer));
    };
    Ok(migration)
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
        | Answer::Progress(_)
        | Answer::Migration(_)
        | Answer::History(_)
        | Answer::Operating(_)
        | Answer::Ordered(_)
        | Answer::Moves(_)
        | Answer::Advanced(_)
        | Answer::Noted(_)
        | Answer::Protecting(_) => MetaError::Mismatch,
    }
}

#[cfg(test)]
mod tests;
