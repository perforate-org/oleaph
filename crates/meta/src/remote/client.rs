//! The operations on the meta shard, each run on its leader.

use std::collections::BTreeSet;
use std::io;
use std::time::SystemTime;

use oleaph_changes::History;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Replicated, Transaction};
use oleaph_jobs::PublisherId;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{AppName, Deadline, Digest, Install, Packed};
use oleaph_wal::Protection;

use crate::apps::Spending;
use crate::apps::bodies::disuse::{self, Archived};
use crate::apps::bodies::{self, Consignment, Weighed};
use crate::apps::controllers::{self, Controllers, Controlling, Installer, Leave};
use crate::apps::data::looked::Looked;
use crate::apps::data::stand_ins::{self, Tenure};
use crate::apps::data::starting::{self, Progress, Started, settle};
use crate::apps::data::{self, Migration};
use crate::apps::history::{Act, author};
use crate::apps::publications::{self, Due, Publication, Published, Standing, seconds};
use crate::apps::publishers::{self, Enrolled, Enrolling, Entry};
use crate::apps::rollouts::seen::Sighting;
use crate::apps::rollouts::{self, Rolling, Steering};
use crate::apps::{self, Installing};
use crate::nodes::announcement::Announcement;
use crate::nodes::keepers::{LAYOUTS, Layouts};
use crate::nodes::levels::{self, COURSE};
use crate::nodes::placement::{Placement, Reported};
use crate::registry::{
    NEXT, NEXT_SPACE, Registry, next_id, next_space, recorded, retried, shard_key, space_key,
};
use crate::space::durability::Durability;
use crate::space::mix::Mix;
use crate::space::signing::{self, Protecting};
use crate::space::{Assurance, Space, SpaceName};
use crate::{MetaError, Result};
use oleaph_levels::Heading;

const FOUNDED: u8 = 1;
const TAKEN: u8 = 2;
const SPENT: u8 = 3;

const ALLOWED: u8 = 1;
const ALIKE: u8 = 2;

const KEPT: u8 = 1;
const UNKEPT: u8 = 2;

/// The tag of a name that no space has.
const UNKNOWN: u8 = 3;

/// Takes the id the next split names its new shard, through `meta`, the
/// meta shard's leader. No two calls get the same id, and an id is never
/// handed out again, even when its split then fails.
///
/// # Errors
///
/// [`MetaError::Consensus`] when `meta` is not the leader or the commit fails,
/// [`MetaError::Exhausted`] when every id is taken, and
/// [`MetaError::Contended`] when other transactions kept overtaking it.
pub async fn allocate(meta: &impl Replicated) -> Result<ShardId> {
    retried(|| try_allocate(meta)).await
}

async fn try_allocate(meta: &impl Replicated) -> Result<ShardId> {
    let mut txn = meta.begin().await?;
    let next = take_id(&mut txn)?;
    let _version = txn.commit().await?;
    Ok(next)
}

/// Takes the next shard id in `txn`.
fn take_id(txn: &mut impl Transaction) -> Result<ShardId> {
    let next = next_id(txn.get(NEXT)?.as_deref())?;
    let after = next.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(NEXT, after.to_le_bytes());
    Ok(next)
}

/// What [`create`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Created {
    /// The space is new, and this is its first shard, recorded on the
    /// replicas asked for: they are to start it.
    Founded(Shard),
    /// A space of that name is there already: this one. Nothing
    /// changed.
    Taken(Space),
    /// The space's id or its shard's, as a charter names them, was
    /// handed out already, or is the default's. Nothing changed.
    Spent,
}

impl Created {
    /// Appends
    ///
    /// ```text
    /// 1 founded shard | 2 taken bytes(space) | 3 spent
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Founded(shard) => {
                out.push(FOUNDED);
                shard.encode(out)
            }
            Self::Taken(space) => {
                out.push(TAKEN);
                space.put(out)
            }
            Self::Spent => {
                out.push(SPENT);
                Ok(())
            }
        }
    }

    /// Reads what [`Created::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            FOUNDED => Self::Founded(Shard::decode(reader)?),
            TAKEN => Self::Taken(Space::decode(reader.bytes()?)?),
            SPENT => Self::Spent,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Makes a crash fault tolerant space called `name` through `meta`,
/// the meta shard's leader.
///
/// It takes an id for the space and one for its first shard, which
/// holds every key of it, and records that shard on `replicas` at
/// membership `membership`. The replicas are then to start the shard,
/// which [`Created::Founded`] names; until they do, its keys cannot be
/// reached.
///
/// # Errors
///
/// As [`allocate`], and [`MetaError::Record`] when a record there does
/// not decode.
pub async fn create(
    meta: &impl Replicated,
    name: &SpaceName,
    replicas: &BTreeSet<NodeId>,
    membership: u64,
) -> Result<Created> {
    retried(|| try_create(meta, name, replicas, membership)).await
}

async fn try_create(
    meta: &impl Replicated,
    name: &SpaceName,
    replicas: &BTreeSet<NodeId>,
    membership: u64,
) -> Result<Created> {
    let mut txn = meta.begin().await?;
    if let Some(recorded) = recorded(&mut txn, name)? {
        return Ok(Created::Taken(recorded));
    }
    let id = next_space(txn.get(NEXT_SPACE)?.as_deref())?;
    let after = id.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(NEXT_SPACE, after.to_le_bytes());
    let mut record = Vec::new();
    Space::new(id, Assurance::Cft).encode(&mut record)?;
    txn.put(space_key(name), record);
    let shard = Shard::whole(id, take_id(&mut txn)?);
    let mut placement = Vec::new();
    Placement::new(shard.clone(), replicas.clone(), membership).encode(&mut placement)?;
    txn.put(shard_key(shard.id()), placement);
    let _version = txn.commit().await?;
    Ok(Created::Founded(shard))
}

/// Records a Byzantine fault tolerant space that a charter names,
/// through `meta`, the meta shard's leader, so that clients find it.
///
/// The space is called `name` and has id `space`; the committee
/// of `members` decides its one shard, `shard`.
///
/// A charter fixes the ids, so the registry takes them only if it never
/// handed them out, and hands out only later ones from then on. Recording
/// the same space again changes nothing, and answers as the first
/// time did.
///
/// # Errors
///
/// As [`create`].
pub async fn charter(
    meta: &impl Replicated,
    name: &SpaceName,
    space: SpaceId,
    shard: ShardId,
    members: &BTreeSet<NodeId>,
) -> Result<Created> {
    retried(|| try_charter(meta, name, space, shard, members)).await
}

async fn try_charter(
    meta: &impl Replicated,
    name: &SpaceName,
    space: SpaceId,
    shard: ShardId,
    members: &BTreeSet<NodeId>,
) -> Result<Created> {
    let chartered = Space::new(space, Assurance::Bft);
    let whole = Shard::whole(space, shard);
    let mut txn = meta.begin().await?;
    if let Some(recorded) = recorded(&mut txn, name)? {
        return Ok(if recorded == chartered {
            Created::Founded(whole)
        } else {
            Created::Taken(recorded)
        });
    }
    let next = next_space(txn.get(NEXT_SPACE)?.as_deref())?;
    let next_shard = next_id(txn.get(NEXT)?.as_deref())?;
    if space < next || shard < next_shard {
        return Ok(Created::Spent);
    }
    let after = space.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    let after_shard = shard.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(NEXT_SPACE, after.to_le_bytes());
    txn.put(NEXT, after_shard.to_le_bytes());
    let mut record = Vec::new();
    chartered.encode(&mut record)?;
    txn.put(space_key(name), record);
    let mut placement = Vec::new();
    Placement::new(whole.clone(), members.clone(), 0).encode(&mut placement)?;
    txn.put(shard_key(shard), placement);
    let _version = txn.commit().await?;
    Ok(Created::Founded(whole))
}

/// What [`mix`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mixing {
    /// One transaction may span the two spaces from now on.
    Allowed(Mix),
    /// They are one space, or alike in assurance: a transaction may
    /// span them without leave. Nothing changed.
    Alike,
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

impl Mixing {
    /// Appends
    ///
    /// ```text
    /// 1 allowed low u32 high u32 | 2 alike | 3 unknown bytes(name)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Allowed(mix) => {
                out.push(ALLOWED);
                mix.encode(out);
                Ok(())
            }
            Self::Alike => {
                out.push(ALIKE);
                Ok(())
            }
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                put_bytes(out, name.as_str().as_bytes())
            }
        }
    }

    /// Reads what [`Mixing::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            ALLOWED => Self::Allowed(Mix::decode(reader)?),
            ALIKE => Self::Alike,
            UNKNOWN => Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Gives one transaction leave to span the spaces called `one` and
/// `other`, of different assurances, through `meta`, the meta shard's
/// leader. Giving it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn mix(meta: &impl Replicated, one: &SpaceName, other: &SpaceName) -> Result<Mixing> {
    retried(|| try_mix(meta, one, other)).await
}

async fn try_mix(meta: &impl Replicated, one: &SpaceName, other: &SpaceName) -> Result<Mixing> {
    let mut txn = meta.begin().await?;
    let Some(first) = recorded(&mut txn, one)? else {
        return Ok(Mixing::Unknown(one.clone()));
    };
    let Some(second) = recorded(&mut txn, other)? else {
        return Ok(Mixing::Unknown(other.clone()));
    };
    let mix = Mix::new(first.id(), second.id());
    let Some(mix) = mix.filter(|_| first.assurance() != second.assurance()) else {
        return Ok(Mixing::Alike);
    };
    txn.put(mix.key(), Vec::new());
    let _version = txn.commit().await?;
    Ok(Mixing::Allowed(mix))
}

/// What [`keep`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeping {
    /// The space's replicas keep its writes so from now on, as each
    /// node learns of it.
    Kept(Space, Durability),
    /// A Byzantine fault tolerant space syncs each write: its members
    /// answer for what they acknowledged. Nothing changed.
    Unkept(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

impl Keeping {
    /// Appends
    ///
    /// ```text
    /// 1 kept bytes(space) durability | 2 unkept bytes(space)
    /// 3 unknown bytes(name)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Kept(space, durability) => {
                out.push(KEPT);
                space.put(out)?;
                durability.encode(out);
                Ok(())
            }
            Self::Unkept(space) => {
                out.push(UNKEPT);
                space.put(out)
            }
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                put_bytes(out, name.as_str().as_bytes())
            }
        }
    }

    /// Reads what [`Keeping::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            KEPT => {
                let space = Space::decode(reader.bytes()?)?;
                Self::Kept(space, Durability::decode(reader)?)
            }
            UNKEPT => Self::Unkept(Space::decode(reader.bytes()?)?),
            UNKNOWN => Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Has the replicas of the space called `name` keep its writes as
/// `durability` says, through `meta`, the meta shard's leader. Keeping it
/// so twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn keep(
    meta: &impl Replicated,
    name: &SpaceName,
    durability: Durability,
) -> Result<Keeping> {
    retried(|| try_keep(meta, name, durability)).await
}

async fn try_keep(
    meta: &impl Replicated,
    name: &SpaceName,
    durability: Durability,
) -> Result<Keeping> {
    let mut txn = meta.begin().await?;
    let Some(space) = recorded(&mut txn, name)? else {
        return Ok(Keeping::Unknown(name.clone()));
    };
    if space.assurance() != Assurance::Cft && durability != Durability::Sync {
        return Ok(Keeping::Unkept(space));
    }
    let key = Durability::key(space.id());
    match durability.record() {
        Some(record) => txn.put(key, record),
        None => txn.delete(key),
    }
    let _version = txn.commit().await?;
    Ok(Keeping::Kept(space, durability))
}

/// Has the shards of the space called `name` install `install`, an
/// app's version, its removal or who may write it, through `meta`, the
/// meta shard's leader. Installing it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn install(
    meta: &impl Replicated,
    name: &SpaceName,
    install: &Install,
) -> Result<Installing> {
    install_as(meta, name, install, Installer::Operator).await
}

/// As [`install`], for `installer`, which may be no controller of the
/// space.
pub(crate) async fn install_as(
    meta: &impl Replicated,
    name: &SpaceName,
    install: &Install,
    installer: Installer<'_>,
) -> Result<Installing> {
    if let Some(version) = install.version() {
        let by = (installer, seconds(SystemTime::now()));
        let send = |sent| async move { deliver(meta, name, &sent, by).await };
        let fetch = |digest| part(meta, name, digest, installer);
        return Consignment::deliver(version, send, fetch).await;
    }
    retried(|| try_install(meta, name, install, installer)).await
}

async fn try_install(
    meta: &impl Replicated,
    name: &SpaceName,
    install: &Install,
    installer: Installer<'_>,
) -> Result<Installing> {
    let mut txn = meta.begin().await?;
    let space = match installable(&mut txn, name)? {
        Ok(space) => space,
        Err(other) => return Ok(other),
    };
    match installer.leave(&mut txn, space.id(), install)? {
        Leave::Given => {}
        Leave::Uncontrolled => return Ok(Installing::Uncontrolled(space)),
        Leave::Reserved => return Ok(Installing::Reserved(space)),
    }
    if matches!(install, Install::Reads { .. }) {
        return Ok(Installing::Led(space));
    }
    if let Install::Switch { app, digest } = install {
        let act = Act::new(author(installer), seconds(SystemTime::now()));
        let turned = apps::switch_version(&mut txn, (space.id(), app), *digest, &act)?;
        let came = turned.of(space);
        if came.is_recorded() {
            let _version = txn.commit().await?;
        }
        return Ok(came);
    }
    if let Install::Pause { app, pausing } = install {
        let act = Act::new(author(installer), seconds(SystemTime::now()));
        apps::history::pauses::change(&mut txn, (space.id(), app), pausing, &act)?;
    }
    apps::record(&mut txn, space.id(), install)?;
    let _version = txn.commit().await?;
    Ok(Installing::Installed(space))
}

/// Has the shards of the space called `name` install the version
/// `consignment` names, for `installer` at `now`, through `meta`, the meta
/// shard's leader: once its parts lie in the records or in the consignment, and
/// [`Installing::Lacking`] says which do not.
pub(crate) async fn deliver(
    meta: &impl Replicated,
    name: &SpaceName,
    consignment: &Consignment,
    by: (Installer<'_>, u64),
) -> Result<Installing> {
    retried(|| try_deliver(meta, name, consignment, by)).await
}

async fn try_deliver(
    meta: &impl Replicated,
    name: &SpaceName,
    consignment: &Consignment,
    (installer, now): (Installer<'_>, u64),
) -> Result<Installing> {
    let mut txn = meta.begin().await?;
    let space = match installable(&mut txn, name)? {
        Ok(space) => space,
        Err(other) => return Ok(other),
    };
    if !installer.controls(&mut txn, space.id())? {
        return Ok(Installing::Uncontrolled(space));
    }
    let sizes = apps::sizes(&mut txn, space.id())?;
    let (fresh, formats) = match consignment.weigh(&mut txn, space.id(), &sizes)? {
        Weighed::Fit(fresh, formats) => (fresh, formats),
        Weighed::Lacking(parts) => return Ok(Installing::Lacking(parts)),
        Weighed::Unadmitted(unadmitted) => {
            return Ok(Installing::Unadmitted(space, unadmitted));
        }
    };
    for (digest, part) in &fresh {
        retried(|| keep_part(meta, *digest, part)).await?;
    }
    let act = Act::new(author(installer), now);
    let came = consignment.record(&mut txn, space, (Tenure::Own, &formats), &act)?;
    if came.is_recorded() {
        let _version = txn.commit().await?;
    }
    Ok(came)
}

/// Puts the version that `publication` brings in place in the space called
/// `name`, at `now`, in seconds since 1970, through `meta`, the meta shard's
/// leader. Doing it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub(crate) async fn publish(
    meta: &impl Replicated,
    name: &SpaceName,
    publication: &Publication,
    now: u64,
) -> Result<Published> {
    retried(|| try_publish(meta, name, publication, now)).await
}

async fn try_publish(
    meta: &impl Replicated,
    name: &SpaceName,
    publication: &Publication,
    now: u64,
) -> Result<Published> {
    let mut txn = meta.begin().await?;
    let space = match installable(&mut txn, name)? {
        Ok(space) => space,
        Err(other) => return Ok(Published::Installing(other)),
    };
    let id = space.id();
    let placed = Published::Installing(Installing::Installed(space));
    let (consignment, tenure) = match publications::redeem(&mut txn, space, publication, now)? {
        Due::Settled(published) => return Ok(published),
        Due::Closing(app) => {
            stand_ins::close(&mut txn, id, &app, now)?;
            publications::spend(&mut txn, id, publication)?;
            let _version = txn.commit().await?;
            return Ok(placed);
        }
        Due::Placing(consignment, tenure) => (consignment, tenure),
    };
    let sizes = apps::sizes(&mut txn, id)?;
    let (fresh, formats) = match consignment.weigh(&mut txn, id, &sizes)? {
        Weighed::Fit(fresh, formats) => (fresh, formats),
        Weighed::Lacking(parts) => {
            // Its pass is to last while they are sent.
            let _version = txn.commit().await?;
            return Ok(Published::Installing(Installing::Lacking(parts)));
        }
        Weighed::Unadmitted(unadmitted) => {
            let refused = Installing::Unadmitted(space, unadmitted);
            return Ok(Published::Installing(refused));
        }
    };
    for (digest, part) in &fresh {
        retried(|| keep_part(meta, *digest, part)).await?;
    }
    let act = publication.act(now);
    let came = consignment.record(&mut txn, space, (tenure, &formats), &act)?;
    if came.is_recorded() {
        if let Some(plan) = publication.plan() {
            let (app, digest) = consignment.names();
            let begun = rollouts::begin(&mut txn, (id, app), (digest, plan), &act)?;
            if let Err(misfit) = begun {
                return Ok(Published::Installing(Installing::Misfit(space, misfit)));
            }
        }
        publications::spend(&mut txn, id, publication)?;
        let _version = txn.commit().await?;
    }
    Ok(Published::Installing(came))
}

/// The publisher `id` of the space called `name` as it stands, if it is one,
/// read through `meta`, the meta shard's leader.
///
/// # Errors
///
/// As [`create`].
pub(crate) async fn standing(
    meta: &impl Replicated,
    name: &SpaceName,
    id: PublisherId,
) -> Result<Option<Standing>> {
    let mut txn = meta.begin().await?;
    let Ok(space) = installable(&mut txn, name)? else {
        return Ok(None);
    };
    publications::standing(&mut txn, space.id(), id)
}

/// The part of an app's body of `digest`, as `meta`, the meta shard's leader,
/// has it packed, for `installer` to pack another over: `None` when there is
/// none, or `installer` has no apps installed in the space called `name`.
/// Which apps have the part is not asked: who names a digest had the part, or
/// was told of it.
pub(crate) async fn part(
    meta: &impl Replicated,
    name: &SpaceName,
    digest: Digest,
    installer: Installer<'_>,
) -> Result<Option<Packed>> {
    let mut txn = meta.begin().await?;
    let Ok(space) = installable(&mut txn, name)? else {
        return Ok(None);
    };
    if installer.controls(&mut txn, space.id())? {
        bodies::part(&mut txn, digest)
    } else {
        Ok(None)
    }
}

/// How far the first install of `app` in the space called `name` is, as `meta`,
/// the meta shard's leader, records it: for `installer`, if it says which apps
/// the space runs.
pub(crate) async fn progress(
    meta: &impl Replicated,
    name: &SpaceName,
    app: &AppName,
    installer: Installer<'_>,
) -> Result<Progress> {
    let mut txn = meta.begin().await?;
    let Ok(space) = installable(&mut txn, name)? else {
        return Ok(Progress::Absent);
    };
    if installer.controls(&mut txn, space.id())? {
        starting::progress(&mut txn, (space.id(), app))
    } else {
        Ok(Progress::Absent)
    }
}

/// How far `app` in the space called `name` is with the data it keeps, as
/// `meta`, the meta shard's leader, records it: for `installer`, if it says
/// which apps the space runs.
pub(crate) async fn migration(
    meta: &impl Replicated,
    name: &SpaceName,
    app: &AppName,
    installer: Installer<'_>,
) -> Result<Option<Migration>> {
    let mut txn = meta.begin().await?;
    let Ok(space) = installable(&mut txn, name)? else {
        return Ok(None);
    };
    if installer.controls(&mut txn, space.id())? {
        data::migration(&mut txn, (space.id(), app))
    } else {
        Ok(None)
    }
}

/// The space called `name`, if its apps are recorded here, or what
/// installing any comes to.
fn installable(
    txn: &mut impl Transaction,
    name: &SpaceName,
) -> Result<std::result::Result<Space, Installing>> {
    Ok(match recorded(txn, name)? {
        None => Err(Installing::Unknown(name.clone())),
        Some(space) if space.assurance() == Assurance::Cft => Ok(space),
        Some(space) => Err(Installing::Uninstalled(space)),
    })
}

/// Has `meta` keep `part`, of `digest`, of an app's body.
async fn keep_part(meta: &impl Replicated, digest: Digest, part: &Packed) -> Result<()> {
    let mut txn = meta.begin().await?;
    bodies::keep_part(&mut txn, digest, part)?;
    let _version = txn.commit().await?;
    Ok(())
}

/// Deletes the bodies of old versions of apps that nothing needs any more at
/// `now`, neither a replica nor what is `archived`, through `meta`, the meta
/// shard's leader: how many.
///
/// # Errors
///
/// As [`create`], and when a record does not decode.
pub async fn discard(meta: &impl Replicated, now: Deadline, archived: Archived) -> Result<usize> {
    retried(|| try_discard(meta, now, archived)).await
}

async fn try_discard(meta: &impl Replicated, now: Deadline, archived: Archived) -> Result<usize> {
    let mut txn = meta.begin().await?;
    let discarded = disuse::discard(&mut txn, now, archived)?;
    if discarded.is_some() {
        let _version = txn.commit().await?;
    }
    Ok(discarded.unwrap_or(0))
}

/// Has `them`, and no one else, control the space called
/// `name`, through `meta`, the meta shard's leader.
///
/// # Errors
///
/// As [`create`].
pub async fn control(
    meta: &impl Replicated,
    name: &SpaceName,
    them: &Controllers,
) -> Result<Controlling> {
    retried(|| try_control(meta, name, them)).await
}

async fn try_control(
    meta: &impl Replicated,
    name: &SpaceName,
    them: &Controllers,
) -> Result<Controlling> {
    let mut txn = meta.begin().await?;
    let space = match crash_tolerant(&mut txn, name)? {
        Ok(space) => space,
        Err(other) => return Ok(other),
    };
    controllers::record(&mut txn, space.id(), them);
    let _version = txn.commit().await?;
    Ok(Controlling::Controlled(space, them.clone()))
}

/// The controllers of the space called `name`, as `meta`, the meta
/// shard's leader, records them.
///
/// # Errors
///
/// As [`create`].
pub async fn controllers(meta: &impl Replicated, name: &SpaceName) -> Result<Controlling> {
    let mut txn = meta.begin().await?;
    let space = match crash_tolerant(&mut txn, name)? {
        Ok(space) => space,
        Err(other) => return Ok(other),
    };
    let them = controllers::read(&mut txn, space.id())?;
    Ok(Controlling::Controlled(space, them))
}

/// The crash fault tolerant space called `name`, or why its
/// controllers are not recorded here.
fn crash_tolerant(
    txn: &mut impl Transaction,
    name: &SpaceName,
) -> Result<std::result::Result<Space, Controlling>> {
    Ok(match recorded(txn, name)? {
        None => Err(Controlling::Unknown(name.clone())),
        Some(space) if space.assurance() == Assurance::Cft => Ok(space),
        Some(space) => Err(Controlling::Chartered(space)),
    })
}

/// Does what `enrolling` says to the publishers of the space called `name`,
/// through `meta`, the meta shard's leader. Doing it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn enrol(
    meta: &impl Replicated,
    name: &SpaceName,
    enrolling: &Enrolling,
) -> Result<Enrolled> {
    enrol_as(meta, name, enrolling, Installer::Operator).await
}

/// As [`enrol`], for `installer`, which may be no controller of the space.
pub(crate) async fn enrol_as(
    meta: &impl Replicated,
    name: &SpaceName,
    enrolling: &Enrolling,
    installer: Installer<'_>,
) -> Result<Enrolled> {
    retried(|| try_enrol(meta, name, enrolling, installer)).await
}

async fn try_enrol(
    meta: &impl Replicated,
    name: &SpaceName,
    enrolling: &Enrolling,
    installer: Installer<'_>,
) -> Result<Enrolled> {
    let mut txn = meta.begin().await?;
    let space = match recorded(&mut txn, name)? {
        None => return Ok(Enrolled::Unknown(name.clone())),
        Some(space) if space.assurance() == Assurance::Cft => space,
        Some(space) => return Ok(Enrolled::Unrecorded(space)),
    };
    if !installer.controls(&mut txn, space.id())? {
        return Ok(Enrolled::Uncontrolled(space));
    }
    if publishers::record(&mut txn, space.id(), enrolling)? == Entry::Taken {
        return Ok(Enrolled::Taken(space));
    }
    let publishers = publishers::read(&mut txn, space.id())?;
    if *enrolling != Enrolling::List {
        let _version = txn.commit().await?;
    }
    Ok(Enrolled::Enrolled(space, publishers))
}

/// The changes of the versions of `app` in the space called `name`, for
/// `installer`, as `meta`, the meta shard's leader, records them: none when
/// `installer` has no apps installed there.
///
/// # Errors
///
/// As [`create`].
pub(crate) async fn history(
    meta: &impl Replicated,
    (name, app): (&SpaceName, &AppName),
    installer: Installer<'_>,
) -> Result<Option<History>> {
    let mut txn = meta.begin().await?;
    let Ok(space) = installable(&mut txn, name)? else {
        return Ok(None);
    };
    if !installer.controls(&mut txn, space.id())? {
        return Ok(None);
    }
    apps::history::read(&mut txn, space.id(), app).map(Some)
}

/// Does with the version of `app` in the space called `name` that is on its
/// way to everybody what `steering` says, for `installer`, through `meta`, the
/// meta shard's leader.
///
/// # Errors
///
/// As [`create`].
pub(crate) async fn steer(
    meta: &impl Replicated,
    of: (&SpaceName, &AppName),
    steering: &Steering,
    by: (Installer<'_>, u64),
) -> Result<Rolling> {
    retried(|| try_steer(meta, of, steering, by)).await
}

async fn try_steer(
    meta: &impl Replicated,
    (name, app): (&SpaceName, &AppName),
    steering: &Steering,
    (installer, now): (Installer<'_>, u64),
) -> Result<Rolling> {
    let mut txn = meta.begin().await?;
    let space = match recorded(&mut txn, name)? {
        None => return Ok(Rolling::Unknown(name.clone())),
        Some(space) if space.assurance() == Assurance::Cft => space,
        Some(space) => return Ok(Rolling::Unrecorded(space)),
    };
    if !installer.controls(&mut txn, space.id())? {
        return Ok(Rolling::Uncontrolled(space));
    }
    let act = Act::new(author(installer), now);
    let rolling = rollouts::steer(&mut txn, (space, app), steering, &act)?;
    if *steering != Steering::Tell {
        let _version = txn.commit().await?;
    }
    Ok(rolling)
}

/// Records what a replica saw of a version of an app on its way through
/// `meta`, the meta shard's leader, at `now`, in seconds since 1970, and stops
/// or holds that version if it is to be, by all that was seen of it:
/// [`Reported::Stale`] when that is recorded so already, or the version is on
/// its way no more.
///
/// # Errors
///
/// As [`report`].
pub(crate) async fn sight(
    meta: &impl Replicated,
    sighting: &Sighting,
    now: u64,
) -> Result<Reported> {
    retried(async || {
        let mut txn = meta.begin().await?;
        if !rollouts::sight(&mut txn, sighting, now)? {
            return Ok(Reported::Stale);
        }
        let _version = txn.commit().await?;
        Ok(Reported::Recorded)
    })
    .await
}

/// Has the version of an app that is on its way take its next step through
/// `meta`, the meta shard's leader, if it is [due](crate::due) at `now`, in
/// seconds since 1970.
///
/// It is not before each of `shards`, those of the app's space, told that it
/// has the step before: [`Reported::Stale`] then.
///
/// # Errors
///
/// As [`report`].
pub async fn widen(
    meta: &impl Replicated,
    of: (SpaceId, &AppName),
    shards: &BTreeSet<ShardId>,
    now: u64,
) -> Result<Reported> {
    retried(async || {
        let mut txn = meta.begin().await?;
        if !rollouts::advance(&mut txn, of, shards, now)? {
            return Ok(Reported::Stale);
        }
        let _version = txn.commit().await?;
        Ok(Reported::Recorded)
    })
    .await
}

/// Has the replicas of the space called `name` protect the entries
/// their logs hold as `protection` says, through `meta`, the meta shard's
/// leader. Protecting them so twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn protect(
    meta: &impl Replicated,
    name: &SpaceName,
    protection: Protection,
) -> Result<Protecting> {
    retried(|| try_protect(meta, name, protection)).await
}

async fn try_protect(
    meta: &impl Replicated,
    name: &SpaceName,
    protection: Protection,
) -> Result<Protecting> {
    let mut txn = meta.begin().await?;
    let Some(space) = recorded(&mut txn, name)? else {
        return Ok(Protecting::Unknown(name.clone()));
    };
    if space.assurance() != Assurance::Cft {
        return Ok(Protecting::Unprotected(space));
    }
    let key = signing::key(space.id());
    match protection {
        Protection::Signature => txn.put(key, signing::RECORD),
        Protection::Checksum | _ => txn.delete(key),
    }
    let _version = txn.commit().await?;
    Ok(Protecting::Protected(space, protection))
}

/// Records `placement` through `meta`, the meta shard's leader, unless the
/// registry records a newer placement of the shard, or the same one.
///
/// # Errors
///
/// [`MetaError::Consensus`] when `meta` is not the leader or the commit fails,
/// [`MetaError::Record`] when the record there does not decode, and
/// [`MetaError::Contended`] when other transactions kept overtaking it.
pub async fn report(meta: &impl Replicated, placement: &Placement) -> Result<Reported> {
    retried(|| try_report(meta, placement)).await
}

async fn try_report(meta: &impl Replicated, placement: &Placement) -> Result<Reported> {
    let key = shard_key(placement.id());
    let mut txn = meta.begin().await?;
    if let Some(bytes) = txn.get(&key)? {
        let recorded = Placement::decode(&bytes)?;
        if !placement.supersedes(&recorded) {
            return Ok(Reported::Stale);
        }
    }
    let mut value = Vec::new();
    placement.encode(&mut value)?;
    txn.put(key, value);
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records `spending` in the meta shard through `meta`, its leader, in
/// place of what the shard's leader reported before:
/// [`Reported::Stale`] when the meta shard records it so already.
///
/// # Errors
///
/// As [`report`].
pub async fn spend(meta: &impl Replicated, spending: &Spending) -> Result<Reported> {
    retried(|| try_spend(meta, spending)).await
}

async fn try_spend(meta: &impl Replicated, spending: &Spending) -> Result<Reported> {
    let mut txn = meta.begin().await?;
    if !apps::spend(&mut txn, spending)? {
        return Ok(Reported::Stale);
    }
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records through `meta`, the meta shard's leader, what `started` says came of
/// setting an app up: [`Reported::Stale`] when the app is not at that install.
///
/// # Errors
///
/// As [`report`].
pub async fn started(meta: &impl Replicated, started: &Started) -> Result<Reported> {
    retried(|| try_started(meta, started)).await
}

async fn try_started(meta: &impl Replicated, started: &Started) -> Result<Reported> {
    let mut txn = meta.begin().await?;
    if !settle(&mut txn, started)? {
        return Ok(Reported::Stale);
    }
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records through `meta`, the meta shard's leader, how far `looked` says a
/// shard is with the data of an app: [`Reported::Stale`] when it says nothing
/// new.
///
/// # Errors
///
/// As [`report`].
pub async fn looked(meta: &impl Replicated, looked: &Looked) -> Result<Reported> {
    retried(|| try_looked(meta, looked)).await
}

async fn try_looked(meta: &impl Replicated, looked: &Looked) -> Result<Reported> {
    let mut txn = meta.begin().await?;
    if !data::hear(&mut txn, looked)? {
        return Ok(Reported::Stale);
    }
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records `announcement` in the meta shard through `meta`, its leader,
/// or removes the record it removes: [`Reported::Stale`] when the meta
/// shard records it so already.
///
/// # Errors
///
/// [`MetaError::Consensus`] when `meta` is not the leader, or the
/// transaction fails.
pub async fn announce(meta: &impl Replicated, announcement: &Announcement) -> Result<Reported> {
    retried(|| try_announce(meta, announcement)).await
}

async fn try_announce(meta: &impl Replicated, announcement: &Announcement) -> Result<Reported> {
    let (key, value) = (announcement.key(), announcement.value()?);
    let mut txn = meta.begin().await?;
    if announcement.is_told_by(txn.get(&key)?.as_deref())? {
        return Ok(Reported::Stale);
    }
    match value {
        Some(value) => txn.put(key, value),
        None => txn.delete(key),
    }
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records `layouts`, the next after those the meta shard records, through
/// `meta`, its leader: [`Reported::Stale`] when they are not the next, as
/// someone else recorded others since.
///
/// # Errors
///
/// As [`report`].
pub async fn seat(meta: &impl Replicated, layouts: &Layouts) -> Result<Reported> {
    retried(|| try_seat(meta, layouts)).await
}

async fn try_seat(meta: &impl Replicated, layouts: &Layouts) -> Result<Reported> {
    let mut txn = meta.begin().await?;
    let recorded = Layouts::from_record(txn.get(LAYOUTS)?.as_deref())?;
    if !layouts.follows(&recorded) {
        return Ok(Reported::Stale);
    }
    txn.put(LAYOUTS, layouts.record()?);
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// Records `heading`, the next after the one the meta shard records, through
/// `meta`, its leader: [`Reported::Stale`] when it is not the next, as
/// someone else recorded another since.
///
/// # Errors
///
/// As [`report`].
pub async fn head(meta: &impl Replicated, heading: Heading) -> Result<Reported> {
    retried(|| try_head(meta, heading)).await
}

async fn try_head(meta: &impl Replicated, heading: Heading) -> Result<Reported> {
    let mut txn = meta.begin().await?;
    if !levels::replaces(heading, txn.get(COURSE)?.as_deref())? {
        return Ok(Reported::Stale);
    }
    txn.put(COURSE, levels::record(heading));
    let _version = txn.commit().await?;
    Ok(Reported::Recorded)
}

/// The registry as `meta`, the meta shard's leader, holds it now: a
/// linearizable read.
///
/// # Errors
///
/// [`MetaError::Consensus`] when `meta` is not the leader, and
/// [`MetaError::Record`] when a record does not decode.
pub async fn registry(meta: &impl Replicated) -> Result<Registry> {
    Ok(meta.read(|state| Registry::read(state.kv())).await??)
}

#[cfg(test)]
mod tests {
    use oleaph_levels::{Course, Release, Step};
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::future::ready;
    use std::time::{Duration, UNIX_EPOCH};

    use futures_util::FutureExt as _;
    use oleaph_consensus::{NodeId, Peer, Replicated as _};
    use oleaph_crypto::NodeSecret;
    use oleaph_storage::{Abort, Deadline, Digest, Install, TxnId};

    use super::{Heading, Reported, announce, head, install, registry, retried, seat};
    use crate::alone::Alone;
    use crate::apps::Installing;
    use crate::apps::bodies::{Module, module};
    use crate::keepers::{Keeper, Layouts, Room};
    use crate::registry::ATTEMPTS;
    use crate::space::{Space, SpaceName};
    use crate::{Absence, Announcement, Away, Known, MetaError, Result};

    #[test]
    fn a_silent_node_is_away_until_it_is_back() {
        let meta = Alone::empty();
        let say = |said| announce(&meta, &said).now_or_never().unwrap().unwrap();
        let node = NodeId::new(4);
        let since = Deadline::from_millis(7);
        let key = NodeSecret::from_seed([4; 32]).transport_key();
        let peer = Peer::new(([10, 0, 0, 4], 7000).into(), key);
        let silence = Absence::new(node, peer.clone(), Away::Silent(since));
        let draining = Absence::new(node, peer, Away::Draining);
        assert_eq!(say(Announcement::Away(silence.clone())), Reported::Recorded);
        assert_eq!(
            say(Announcement::Away(silence.clone())),
            Reported::Stale,
            "again"
        );
        let drained = draining.clone();
        assert_eq!(say(Announcement::Away(draining)), Reported::Recorded);
        let read = || registry(&meta).now_or_never().unwrap().unwrap();
        assert_eq!(read().draining(), [node].into());
        assert!(read().away().eq([&silence, &drained]), "both");
        assert_eq!(say(Announcement::Back(silence)), Reported::Recorded);
        assert!(read().away().eq([&drained]), "it answers");
        assert_eq!(read().draining(), [node].into(), "still");
    }

    #[test]
    fn a_keeper_is_recorded_and_seated_until_it_is_none() {
        let meta = Alone::empty();
        let say = |said| announce(&meta, &said).now_or_never().unwrap().unwrap();
        let place = "tokyo/a".parse().unwrap();
        let room = Room::new(10).unwrap();
        let keepers = [
            Keeper::new(NodeId::new(1), room, Some(place)),
            Keeper::new(NodeId::new(2), room, None),
            Keeper::new(NodeId::new(3), room, None),
        ];
        for keeper in keepers.clone() {
            assert_eq!(
                say(Announcement::Keeper(keeper.clone())),
                Reported::Recorded
            );
            assert_eq!(say(Announcement::Keeper(keeper)), Reported::Stale, "again");
        }
        let one = Layouts::default().next(&keepers, &BTreeSet::new()).unwrap();
        let seats = |layouts| seat(&meta, layouts).now_or_never().unwrap().unwrap();
        assert_eq!(seats(&one), Reported::Recorded);
        assert_eq!(seats(&one), Reported::Stale, "not the next any more");
        let read = || registry(&meta).now_or_never().unwrap().unwrap();
        let recorded = read();
        assert_eq!(recorded.keepers().collect::<Vec<_>>(), keepers.each_ref());
        let shares: Vec<usize> = recorded.seated().map(|(_, share)| share).collect();
        assert_eq!(shares, [256; 3], "one seat of each group");
        assert_eq!(recorded.into_layouts(), one);
        let gone = Announcement::NoKeeper(NodeId::new(1));
        assert_eq!(say(gone.clone()), Reported::Recorded);
        assert_eq!(say(gone), Reported::Stale, "none already");
        assert_eq!(
            read().keepers().collect::<Vec<_>>(),
            keepers[1..].iter().collect::<Vec<_>>()
        );
    }

    fn aborted() -> MetaError {
        let abort = Abort::RolledBack(TxnId::new(1));
        MetaError::Consensus(oleaph_consensus::Error::Storage(
            oleaph_storage::Error::Aborted(abort),
        ))
    }

    /// Runs `retried` on attempts that answer `answers` in turn, and
    /// returns its outcome and how many attempts it made.
    fn run(answers: impl Fn(usize) -> Result<u8>) -> (Result<u8>, usize) {
        let made = Cell::new(0);
        let outcome = retried(|| {
            let answer = answers(made.get());
            made.set(made.get().saturating_add(1));
            ready(answer)
        })
        .now_or_never();
        (outcome.expect("ready at once"), made.get())
    }

    #[test]
    fn an_app_installs_with_every_part_of_its_body() {
        let meta = Alone::empty();
        let body = vec![7; oleaph_storage::Packed::PART + 1];
        let digest = Digest::component(&body);
        let app = Install::App {
            app: "shop".parse().unwrap(),
            body: body.clone(),
        };
        let installed = install(&meta, &SpaceName::default_name(), &app).now_or_never();
        assert_eq!(
            installed.unwrap().unwrap(),
            Installing::Installed(Space::founding())
        );
        let kept = meta.read(|state| module(state.kv(), digest)).now_or_never();
        let kept = kept.unwrap().unwrap().unwrap();
        assert_eq!(kept.and_then(Module::body), Some(body));
    }

    #[test]
    fn an_abort_runs_the_attempt_again() {
        let (outcome, made) = run(|made| if made < 2 { Err(aborted()) } else { Ok(7) });
        assert!(matches!(outcome, Ok(7)), "{outcome:?}");
        assert_eq!(made, 3, "two aborts, then the commit");
    }

    #[test]
    fn a_write_a_leader_change_lost_runs_again() {
        let (outcome, made) = run(|made| {
            if made < 1 {
                Err(MetaError::Consensus(oleaph_consensus::Error::Lost {
                    leader: None,
                }))
            } else {
                Ok(7)
            }
        });
        assert!(matches!(outcome, Ok(7)), "{outcome:?}");
        assert_eq!(made, 2, "lost once, then the commit");
    }

    #[test]
    fn another_error_ends_it_at_once() {
        let (outcome, made) = run(|_| {
            Err(MetaError::Consensus(oleaph_consensus::Error::NotLeader {
                leader: None,
            }))
        });
        assert!(
            matches!(
                outcome,
                Err(MetaError::Consensus(
                    oleaph_consensus::Error::NotLeader { .. }
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(made, 1, "not run again");
    }

    #[test]
    fn aborting_every_time_is_contention() {
        let (outcome, made) = run(|_| Err(aborted()));
        assert!(matches!(outcome, Err(MetaError::Contended)), "{outcome:?}");
        assert_eq!(made, ATTEMPTS, "every attempt");
    }

    #[test]
    fn a_heading_is_recorded_only_after_the_one_before_it() {
        let meta = Alone::empty();
        let say = |heading| head(&meta, heading).now_or_never().unwrap().unwrap();
        let recorded = || registry(&meta).now_or_never().unwrap().unwrap().heading();
        assert_eq!(recorded(), None);
        let first = Heading::new(Course::first(Release::OURS));
        assert_eq!(say(first), Reported::Recorded);
        let raised = first.then(Step::Raise).unwrap();
        assert_eq!(
            say(raised.then(Step::Settle).unwrap()),
            Reported::Stale,
            "never tried"
        );
        assert_eq!(say(raised), Reported::Recorded);
        assert_eq!(say(raised), Reported::Stale, "again");
        assert_eq!(recorded(), Some(raised));
    }

    #[test]
    fn a_node_tells_its_release_once() {
        let meta = Alone::empty();
        let at = |secs| UNIX_EPOCH + Duration::from_secs(secs);
        let say = |release, since| {
            let known = Known::new(NodeId::new(1), release, since);
            let known = Announcement::Release(known);
            let told = announce(&meta, &known);
            told.now_or_never().unwrap().unwrap()
        };
        assert_eq!(say(Release::OURS, at(5)), Reported::Recorded);
        assert_eq!(say(Release::OURS, at(9)), Reported::Stale, "started again");
        let next = Release::of(Release::OURS.newest().next());
        assert_eq!(say(next, at(12)), Reported::Recorded);
        let told = registry(&meta).now_or_never().unwrap().unwrap();
        assert_eq!(told.known(NodeId::new(1)).unwrap().release(), next);
    }
}
