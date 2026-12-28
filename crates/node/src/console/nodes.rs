//! What the console does with the nodes of the cluster: take one in, have
//! its replicas vote, empty it, and take it out. Each works on any node that
//! holds a replica of the meta shard: the leaders of the shards make the
//! changes.

use std::collections::BTreeSet;
use std::sync::Arc;

use oleaph_consensus::{Members, Peer, Replicated as _};
use oleaph_meta::{Absence, Announcement, Away, Meta, Registry};
use oleaph_net::{Change, Quic, Replica, Store};
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

use crate::chores::balance::homes::plan::VOTERS;
use crate::chores::balance::homes::{self, Unchanged};

/// Takes `id`, reached as `peer`, into the cluster as a learner: of every
/// shard this node holds while the cluster is small, and of the meta shard
/// alone once its voters are as many as they get. The node gets its shards
/// from the rounds that even the nodes out then. Asked again, as when a shard
/// had no leader yet, it goes on with the shards that did not.
pub(super) async fn add(store: &Store, ask: &Quic, id: NodeId, peer: &Peer) -> String {
    let learn = || Change::Learn(id, peer.clone());
    let grown = store.inbox().replica(ShardId::META).is_some_and(|meta| {
        let members = meta.members();
        let voters = members.peers().filter(|(node, _)| members.votes(*node));
        voters.count() >= VOTERS
    });
    if grown {
        return done([(
            ShardId::META,
            change(store, ask, ShardId::META, learn()).await,
        )]);
    }
    everywhere(store, ask, learn).await
}

/// Makes `id` a voter of every shard this node holds, but those where it is.
pub(super) async fn promote(store: &Store, ask: &Quic, id: NodeId) -> String {
    everywhere(store, ask, || Change::Vote(id)).await
}

/// Has others take over the shards of `id`, so that it can be taken out, or
/// says which it still holds.
pub(super) async fn drain(store: &Store, ask: &Quic, id: NodeId) -> String {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return NO_META.to_owned();
    };
    let meta = Meta::new(&meta, ask);
    let registry = match meta.registry().await {
        Ok(registry) => registry,
        Err(error) => return format!("error: {error}"),
    };
    let mut nodes = store.inbox().memberships().nodes();
    // One that another took the place of in the meta shard is no member of
    // it for a moment, until it learns again.
    let away = registry.away();
    nodes.extend(away.map(|absence| (absence.node(), absence.peer().clone())));
    let Some(peer) = nodes.get(&id) else {
        return format!("error: there is no node {id}");
    };
    let mut leaving = registry.draining();
    let _new: bool = leaving.insert(id);
    if nodes.keys().filter(|node| !leaving.contains(node)).count() < VOTERS {
        return format!(
            "error: a shard is kept by {VOTERS} nodes, and fewer would be left: add one first"
        );
    }
    let draining = Absence::new(id, peer.clone(), Away::Draining);
    if let Err(error) = meta.announce(Announcement::Away(draining)).await {
        return format!("error: {error}");
    }
    match holding(&registry, id) {
        held if held.is_empty() => format!("ok: {id} holds no shard; `remove` takes it out"),
        held => format!("ok: {id} is being emptied; it holds {}", list(&held)),
    }
}

/// Lets `id` hold shards again.
pub(super) async fn undrain(store: &Store, ask: &Quic, id: NodeId) -> String {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return NO_META.to_owned();
    };
    match back(&Meta::new(&meta, ask), id, |away| away == Away::Draining).await {
        Ok(0) => format!("error: {id} is not being drained"),
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("error: {error}"),
    }
}

/// Takes `id` out of every shard this node holds. In a cluster whose shards
/// are on some of its nodes only, `id` is to hold none any more but the meta
/// shard.
pub(super) async fn remove(store: &Store, ask: &Quic, id: NodeId) -> String {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return NO_META.to_owned();
    };
    if store.inbox().memberships().nodes().len() <= VOTERS {
        return everywhere(store, ask, || Change::Leave(id)).await;
    }
    let calls = Meta::new(&meta, ask);
    let registry = match calls.registry().await {
        Ok(registry) => registry,
        Err(error) => return format!("error: {error}"),
    };
    let held = holding(&registry, id);
    if !held.is_empty() {
        return format!("error: {id} holds {}: `drain` it first", list(&held));
    }
    let left = change(store, ask, ShardId::META, Change::Leave(id)).await;
    if left.is_ok()
        && let Err(error) = back(&calls, id, |_| true).await
    {
        return format!("error: {error}");
    }
    done([(ShardId::META, left)])
}

/// What a node without a replica of the meta shard says.
const NO_META: &str = "error: this node holds no replica of the meta shard";

/// Forgets why `id` is away, of the reasons that `of` picks: how many it
/// forgot.
async fn back(
    meta: &Meta<'_, Arc<Replica>, Quic>,
    id: NodeId,
    of: fn(Away) -> bool,
) -> Result<usize, oleaph_meta::MetaError> {
    let registry = meta.registry().await?;
    let forgotten = reasons(registry.away(), id, of);
    for absence in &forgotten {
        let _reported = meta.announce(Announcement::Back(absence.clone())).await?;
    }
    Ok(forgotten.len())
}

/// Why `id` is away, of the reasons that `of` picks from `away`.
fn reasons<'registry>(
    away: impl Iterator<Item = &'registry Absence>,
    id: NodeId,
    of: fn(Away) -> bool,
) -> Vec<Absence> {
    let own = away.filter(|absence| absence.node() == id && of(absence.away()));
    own.cloned().collect()
}

/// The shards but the meta shard that `registry` places on `id`.
fn holding(registry: &Registry, id: NodeId) -> BTreeSet<ShardId> {
    let placed = registry.placements();
    placed
        .filter(|placement| placement.replicas().contains(&id))
        .map(oleaph_meta::Placement::id)
        .collect()
}

/// Has the leader of `shard`, as this node's replica knows it, make
/// `made`, unless the members are so already.
async fn change(store: &Store, ask: &Quic, shard: ShardId, made: Change) -> Result<(), Unchanged> {
    let replica = store.inbox().replica(shard);
    let replica = replica.ok_or(Unchanged::NoReplica(shard))?;
    let members = replica.members();
    if is_made(&made, &members) {
        return Ok(());
    }
    // Without a leader, this node says why it cannot.
    let leader = replica.status().leader().unwrap_or_else(|| store.id());
    let peer = members.peer(leader).ok_or(Unchanged::NoReplica(shard))?;
    homes::change((store, ask), (leader, peer), shard, made).await
}

/// Whether `members` are already as `made` is to have them. A voter does not
/// become a learner, and one who is no member may be a slip.
fn is_made(made: &Change, members: &Members) -> bool {
    match made {
        Change::Learn(node, peer) => !members.votes(*node) && members.peer(*node) == Some(peer),
        Change::Vote(node) => members.votes(*node),
        Change::Replace { .. } | Change::Leave(_) | _ => false,
    }
}

/// Has every shard this node holds change its members as `made` says: how
/// it went, as [`done`] shows it.
async fn everywhere(store: &Store, ask: &Quic, made: impl Fn() -> Change) -> String {
    let mut outcomes = Vec::new();
    for replica in super::holding::held(store) {
        let shard = replica.shard_id();
        outcomes.push((shard, change(store, ask, shard, made()).await));
    }
    done(outcomes)
}

/// The shards that did as they were asked, or the first that did not.
fn done(outcomes: impl IntoIterator<Item = (ShardId, Result<(), Unchanged>)>) -> String {
    let mut shards = Vec::new();
    for (shard, outcome) in outcomes {
        match outcome {
            Ok(()) => shards.push(shard),
            Err(error) => return format!("error on {shard}: {error}"),
        }
    }
    format!("ok on {}", list(&shards))
}

/// `shards`, one after the other.
fn list<'shards>(shards: impl IntoIterator<Item = &'shards ShardId>) -> String {
    let shards: Vec<String> = shards.into_iter().map(ShardId::to_string).collect();
    shards.join(", ")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_storage::Deadline;

    use super::*;

    #[test]
    fn a_node_is_away_for_its_own_reasons() {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [4; 32]).verifying_key();
        let peer = Peer::new(([10, 0, 0, 4], 7000).into(), key);
        let away = |id, away| Absence::new(NodeId::new(id), peer.clone(), away);
        let silent = Away::Silent(Deadline::from_millis(1));
        let all = [
            away(1, silent),
            away(1, Away::Draining),
            away(2, Away::Draining),
        ];
        let of = |of| reasons(all.iter(), NodeId::new(1), of);
        assert_eq!(of(|why| why == Away::Draining), all[1..2]);
        assert_eq!(of(|_| true), all[..2]);
    }
    #[test]
    fn a_change_is_made_once() {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [4; 32]).verifying_key();
        let peer = |port| Peer::new(([10, 0, 0, 4], port).into(), key.clone());
        let [one, two, three] = [1, 2, 3].map(NodeId::new);
        let peers = BTreeMap::from([(one, peer(1)), (two, peer(2))]);
        let members = Members::new([one].into(), peers, 5);
        let is_made = |made| is_made(&made, &members);
        assert!(is_made(Change::Learn(two, peer(2))));
        assert!(!is_made(Change::Learn(two, peer(9))), "it moved");
        assert!(!is_made(Change::Learn(three, peer(2))), "another");
        assert!(!is_made(Change::Learn(one, peer(1))), "it votes");
        assert!(is_made(Change::Vote(one)));
        assert!(!is_made(Change::Vote(two)));
        assert!(!is_made(Change::Leave(three)));
    }
}
