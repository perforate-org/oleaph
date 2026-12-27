//! The operations on the meta shard, each run on its leader.

use std::collections::BTreeSet;
use std::future::Future;

use oleaph_consensus::{NodeId, Replicated, Transaction};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Digest, Install, Packed};
use oleaph_wal::Protection;

use crate::apps::Spending;
use crate::apps::bodies::{self, Consignment, Weighed};
use crate::apps::controllers::{self, Controllers, Installer, Leave};
use crate::apps::{self, Installing};
use crate::namespace::durability::Durability;
use crate::namespace::mix::Mix;
use crate::namespace::signing;
use crate::namespace::{Assurance, Namespace, NamespaceName};
use crate::nodes::announcement::Announcement;
use crate::nodes::keepers::{LAYOUTS, Layouts};
use crate::nodes::placement::{Placement, Reported};
use crate::registry::{
    NEXT, NEXT_NAMESPACE, Registry, namespace_key, next_id, next_namespace, shard_key,
};
use crate::{MetaError, Result};

/// How many times a transaction that another one overtook is run again.
const ATTEMPTS: usize = 8;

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

/// Runs `attempt` until it does not abort, [`ATTEMPTS`] times at most:
/// an abort means another transaction overtook it, and a write a leader
/// change lost never took effect, so running it again may succeed.
pub(crate) async fn retried<T, F>(mut attempt: impl FnMut() -> F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    for _ in 0..ATTEMPTS {
        match attempt().await {
            Err(MetaError::Consensus(error)) if error.may_run_again() => {}
            outcome => return outcome,
        }
    }
    Err(MetaError::Contended)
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
    /// The namespace is new, and this is its first shard, recorded on the
    /// replicas asked for: they are to start it.
    Founded(Shard),
    /// A namespace of that name is there already: this one. Nothing
    /// changed.
    Taken(Namespace),
    /// The namespace's id or its shard's, as a charter names them, was
    /// handed out already, or is the default's. Nothing changed.
    Spent,
}

/// Makes a crash fault tolerant namespace called `name` through `meta`,
/// the meta shard's leader.
///
/// It takes an id for the namespace and one for its first shard, which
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
    name: &NamespaceName,
    replicas: &BTreeSet<NodeId>,
    membership: u64,
) -> Result<Created> {
    retried(|| try_create(meta, name, replicas, membership)).await
}

async fn try_create(
    meta: &impl Replicated,
    name: &NamespaceName,
    replicas: &BTreeSet<NodeId>,
    membership: u64,
) -> Result<Created> {
    let mut txn = meta.begin().await?;
    if let Some(recorded) = recorded(&mut txn, name)? {
        return Ok(Created::Taken(recorded));
    }
    let id = next_namespace(txn.get(NEXT_NAMESPACE)?.as_deref())?;
    let after = id.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(NEXT_NAMESPACE, after.to_le_bytes());
    let mut record = Vec::new();
    Namespace::new(id, Assurance::Cft).encode(&mut record)?;
    txn.put(namespace_key(name), record);
    let shard = Shard::whole(id, take_id(&mut txn)?);
    let mut placement = Vec::new();
    Placement::new(shard.clone(), replicas.clone(), membership).encode(&mut placement)?;
    txn.put(shard_key(shard.id()), placement);
    let _version = txn.commit().await?;
    Ok(Created::Founded(shard))
}

/// Records a Byzantine fault tolerant namespace that a charter names,
/// through `meta`, the meta shard's leader, so that clients find it.
///
/// The namespace is called `name` and has id `namespace`; the committee
/// of `members` decides its one shard, `shard`.
///
/// A charter fixes the ids, so the registry takes them only if it never
/// handed them out, and hands out only later ones from then on. Recording
/// the same namespace again changes nothing, and answers as the first
/// time did.
///
/// # Errors
///
/// As [`create`].
pub async fn charter(
    meta: &impl Replicated,
    name: &NamespaceName,
    namespace: NamespaceId,
    shard: ShardId,
    members: &BTreeSet<NodeId>,
) -> Result<Created> {
    retried(|| try_charter(meta, name, namespace, shard, members)).await
}

async fn try_charter(
    meta: &impl Replicated,
    name: &NamespaceName,
    namespace: NamespaceId,
    shard: ShardId,
    members: &BTreeSet<NodeId>,
) -> Result<Created> {
    let chartered = Namespace::new(namespace, Assurance::Bft);
    let whole = Shard::whole(namespace, shard);
    let mut txn = meta.begin().await?;
    if let Some(recorded) = recorded(&mut txn, name)? {
        return Ok(if recorded == chartered {
            Created::Founded(whole)
        } else {
            Created::Taken(recorded)
        });
    }
    let next = next_namespace(txn.get(NEXT_NAMESPACE)?.as_deref())?;
    let next_shard = next_id(txn.get(NEXT)?.as_deref())?;
    if namespace < next || shard < next_shard {
        return Ok(Created::Spent);
    }
    let after = namespace.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    let after_shard = shard.get().checked_add(1).ok_or(MetaError::Exhausted)?;
    txn.put(NEXT_NAMESPACE, after.to_le_bytes());
    txn.put(NEXT, after_shard.to_le_bytes());
    let mut record = Vec::new();
    chartered.encode(&mut record)?;
    txn.put(namespace_key(name), record);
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
    /// One transaction may span the two namespaces from now on.
    Allowed(Mix),
    /// They are one namespace, or alike in assurance: a transaction may
    /// span them without leave. Nothing changed.
    Alike,
    /// There is no namespace of this name. Nothing changed.
    Unknown(NamespaceName),
}

/// Gives one transaction leave to span the namespaces called `one` and
/// `other`, of different assurances, through `meta`, the meta shard's
/// leader. Giving it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn mix(
    meta: &impl Replicated,
    one: &NamespaceName,
    other: &NamespaceName,
) -> Result<Mixing> {
    retried(|| try_mix(meta, one, other)).await
}

async fn try_mix(
    meta: &impl Replicated,
    one: &NamespaceName,
    other: &NamespaceName,
) -> Result<Mixing> {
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
    /// The namespace's replicas keep its writes so from now on, as each
    /// node learns of it.
    Kept(Namespace, Durability),
    /// A Byzantine fault tolerant namespace syncs each write: its members
    /// answer for what they acknowledged. Nothing changed.
    Unkept(Namespace),
    /// There is no namespace of this name. Nothing changed.
    Unknown(NamespaceName),
}

/// Has the replicas of the namespace called `name` keep its writes as
/// `durability` says, through `meta`, the meta shard's leader. Keeping it
/// so twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn keep(
    meta: &impl Replicated,
    name: &NamespaceName,
    durability: Durability,
) -> Result<Keeping> {
    retried(|| try_keep(meta, name, durability)).await
}

async fn try_keep(
    meta: &impl Replicated,
    name: &NamespaceName,
    durability: Durability,
) -> Result<Keeping> {
    let mut txn = meta.begin().await?;
    let Some(namespace) = recorded(&mut txn, name)? else {
        return Ok(Keeping::Unknown(name.clone()));
    };
    if namespace.assurance() != Assurance::Cft && durability != Durability::Sync {
        return Ok(Keeping::Unkept(namespace));
    }
    let key = Durability::key(namespace.id());
    match durability.record() {
        Some(record) => txn.put(key, record),
        None => txn.delete(key),
    }
    let _version = txn.commit().await?;
    Ok(Keeping::Kept(namespace, durability))
}

/// Has the shards of the namespace called `name` install `install`, an
/// app's version, its removal or who may write it, through `meta`, the
/// meta shard's leader. Installing it twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn install(
    meta: &impl Replicated,
    name: &NamespaceName,
    install: &Install,
) -> Result<Installing> {
    install_as(meta, name, install, Installer::Operator).await
}

/// As [`install`], for `installer`, which may be no controller of the
/// namespace.
pub(crate) async fn install_as(
    meta: &impl Replicated,
    name: &NamespaceName,
    install: &Install,
    installer: Installer<'_>,
) -> Result<Installing> {
    if let Some(version) = Consignment::version(install) {
        let send = |sent| async move { deliver(meta, name, &sent, installer).await };
        let fetch = |digest| part(meta, name, digest, installer);
        return Consignment::send(version, send, fetch).await;
    }
    retried(|| try_install(meta, name, install, installer)).await
}

async fn try_install(
    meta: &impl Replicated,
    name: &NamespaceName,
    install: &Install,
    installer: Installer<'_>,
) -> Result<Installing> {
    let mut txn = meta.begin().await?;
    let namespace = match installable(&mut txn, name)? {
        Ok(namespace) => namespace,
        Err(other) => return Ok(other),
    };
    match installer.leave(&mut txn, namespace.id(), install)? {
        Leave::Given => {}
        Leave::Uncontrolled => return Ok(Installing::Uncontrolled(namespace)),
        Leave::Reserved => return Ok(Installing::Reserved(namespace)),
    }
    if !apps::record(&mut txn, namespace.id(), install)? {
        return Ok(Installing::Unkept(namespace));
    }
    let _version = txn.commit().await?;
    Ok(Installing::Installed(namespace))
}

/// Has the shards of the namespace called `name` install the version
/// `consignment` names, for `installer`, through `meta`, the meta shard's
/// leader: once its parts lie in the records or in the consignment, and
/// [`Installing::Lacking`] says which do not.
pub(crate) async fn deliver(
    meta: &impl Replicated,
    name: &NamespaceName,
    consignment: &Consignment,
    installer: Installer<'_>,
) -> Result<Installing> {
    retried(|| try_deliver(meta, name, consignment, installer)).await
}

async fn try_deliver(
    meta: &impl Replicated,
    name: &NamespaceName,
    consignment: &Consignment,
    installer: Installer<'_>,
) -> Result<Installing> {
    let mut txn = meta.begin().await?;
    let namespace = match installable(&mut txn, name)? {
        Ok(namespace) => namespace,
        Err(other) => return Ok(other),
    };
    if !installer.controls(&mut txn, namespace.id())? {
        return Ok(Installing::Uncontrolled(namespace));
    }
    let sizes = apps::sizes(&mut txn, namespace.id())?;
    let fresh = match consignment.weigh(&mut txn, namespace.id(), &sizes)? {
        Weighed::Fit(fresh) => fresh,
        Weighed::Lacking(parts) => return Ok(Installing::Lacking(parts)),
        Weighed::Unadmitted(unadmitted) => {
            return Ok(Installing::Unadmitted(namespace, unadmitted));
        }
    };
    for (digest, part) in &fresh {
        retried(|| keep_part(meta, *digest, part)).await?;
    }
    if !consignment.record(&mut txn, namespace.id())? {
        return Ok(Installing::Unkept(namespace));
    }
    let _version = txn.commit().await?;
    Ok(Installing::Installed(namespace))
}

/// The part of an app's body of `digest`, as `meta`, the meta shard's leader,
/// has it packed, for `installer` to pack another over: `None` when there is
/// none, or `installer` has no apps installed in the namespace called `name`.
/// Which apps have the part is not asked: who names a digest had the part, or
/// was told of it.
pub(crate) async fn part(
    meta: &impl Replicated,
    name: &NamespaceName,
    digest: Digest,
    installer: Installer<'_>,
) -> Result<Option<Packed>> {
    let mut txn = meta.begin().await?;
    let Ok(namespace) = installable(&mut txn, name)? else {
        return Ok(None);
    };
    if installer.controls(&mut txn, namespace.id())? {
        bodies::part(&mut txn, digest)
    } else {
        Ok(None)
    }
}

/// The namespace called `name`, if its apps are recorded here, or what
/// installing any comes to.
fn installable(
    txn: &mut impl Transaction,
    name: &NamespaceName,
) -> Result<std::result::Result<Namespace, Installing>> {
    Ok(match recorded(txn, name)? {
        None => Err(Installing::Unknown(name.clone())),
        Some(namespace) if namespace.assurance() == Assurance::Cft => Ok(namespace),
        Some(namespace) => Err(Installing::Uninstalled(namespace)),
    })
}

/// Has `meta` keep `part`, of `digest`, of an app's body.
async fn keep_part(meta: &impl Replicated, digest: Digest, part: &Packed) -> Result<()> {
    let mut txn = meta.begin().await?;
    bodies::keep_part(&mut txn, digest, part)?;
    let _version = txn.commit().await?;
    Ok(())
}

/// What [`control`] or [`controllers`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Controlling {
    /// These are the namespace's controllers from now on.
    Controlled(Namespace, Controllers),
    /// A Byzantine fault tolerant namespace's controllers are those its
    /// charter names. Nothing changed.
    Chartered(Namespace),
    /// There is no namespace of this name. Nothing changed.
    Unknown(NamespaceName),
}

/// Has `them`, and no one else, control the namespace called
/// `name`, through `meta`, the meta shard's leader.
///
/// # Errors
///
/// As [`create`].
pub async fn control(
    meta: &impl Replicated,
    name: &NamespaceName,
    them: &Controllers,
) -> Result<Controlling> {
    retried(|| try_control(meta, name, them)).await
}

async fn try_control(
    meta: &impl Replicated,
    name: &NamespaceName,
    them: &Controllers,
) -> Result<Controlling> {
    let mut txn = meta.begin().await?;
    let namespace = match crash_tolerant(&mut txn, name)? {
        Ok(namespace) => namespace,
        Err(other) => return Ok(other),
    };
    controllers::record(&mut txn, namespace.id(), them);
    let _version = txn.commit().await?;
    Ok(Controlling::Controlled(namespace, them.clone()))
}

/// The controllers of the namespace called `name`, as `meta`, the meta
/// shard's leader, records them.
///
/// # Errors
///
/// As [`create`].
pub async fn controllers(meta: &impl Replicated, name: &NamespaceName) -> Result<Controlling> {
    let mut txn = meta.begin().await?;
    let namespace = match crash_tolerant(&mut txn, name)? {
        Ok(namespace) => namespace,
        Err(other) => return Ok(other),
    };
    let them = controllers::read(&mut txn, namespace.id())?;
    Ok(Controlling::Controlled(namespace, them))
}

/// The crash fault tolerant namespace called `name`, or why its
/// controllers are not recorded here.
fn crash_tolerant(
    txn: &mut impl Transaction,
    name: &NamespaceName,
) -> Result<std::result::Result<Namespace, Controlling>> {
    Ok(match recorded(txn, name)? {
        None => Err(Controlling::Unknown(name.clone())),
        Some(namespace) if namespace.assurance() == Assurance::Cft => Ok(namespace),
        Some(namespace) => Err(Controlling::Chartered(namespace)),
    })
}

/// What [`protect`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Protecting {
    /// The namespace's replicas protect their logs so from now on, as
    /// each node learns of it.
    Protected(Namespace, Protection),
    /// A Byzantine fault tolerant namespace's members always sign what
    /// they vote for. Nothing changed.
    Unprotected(Namespace),
    /// There is no namespace of this name. Nothing changed.
    Unknown(NamespaceName),
}

/// Has the replicas of the namespace called `name` protect the entries
/// their logs hold as `protection` says, through `meta`, the meta shard's
/// leader. Protecting them so twice changes nothing.
///
/// # Errors
///
/// As [`create`].
pub async fn protect(
    meta: &impl Replicated,
    name: &NamespaceName,
    protection: Protection,
) -> Result<Protecting> {
    retried(|| try_protect(meta, name, protection)).await
}

async fn try_protect(
    meta: &impl Replicated,
    name: &NamespaceName,
    protection: Protection,
) -> Result<Protecting> {
    let mut txn = meta.begin().await?;
    let Some(namespace) = recorded(&mut txn, name)? else {
        return Ok(Protecting::Unknown(name.clone()));
    };
    if namespace.assurance() != Assurance::Cft {
        return Ok(Protecting::Unprotected(namespace));
    }
    let key = signing::key(namespace.id());
    match protection {
        Protection::Signature(signer) => {
            let mut record = Vec::new();
            signing::encode_signer(signer, &mut record);
            txn.put(key, record);
        }
        Protection::Checksum | _ => txn.delete(key),
    }
    let _version = txn.commit().await?;
    Ok(Protecting::Protected(namespace, protection))
}

/// The namespace called `name`, as `txn` reads its record.
pub(crate) fn recorded(
    txn: &mut impl Transaction,
    name: &NamespaceName,
) -> Result<Option<Namespace>> {
    if *name == NamespaceName::default_name() {
        return Ok(Some(Namespace::founding()));
    }
    let record = txn.get(&namespace_key(name))?;
    Ok(record.map(|bytes| Namespace::decode(&bytes)).transpose()?)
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
    if txn.get(&key)? == value {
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
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::future::ready;

    use futures_util::FutureExt as _;
    use oleaph_consensus::{NodeId, Replicated as _};
    use oleaph_storage::{Abort, Digest, Install, TxnId};

    use super::{ATTEMPTS, Reported, announce, install, registry, retried, seat};
    use crate::alone::Alone;
    use crate::apps::Installing;
    use crate::apps::bodies::{Module, module};
    use crate::keepers::{Keeper, Layouts, Room};
    use crate::namespace::{Namespace, NamespaceName};
    use crate::{Announcement, MetaError, Result};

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
        let installed = install(&meta, &NamespaceName::default_name(), &app).now_or_never();
        assert_eq!(
            installed.unwrap().unwrap(),
            Installing::Installed(Namespace::founding())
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
}
