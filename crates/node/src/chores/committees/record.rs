//! Recording each shard's committee changes, its splits, and the handovers
//! of its keys, in the registry.
//!
//! Each member of the registry's committee asks, now and then, how every
//! shard the registry records went on past the epoch it records, and
//! records each change it learns, in order, as the shard's committee
//! made it; and whether a quorum of the shard's committee endorsed a
//! split of the span the registry records for it, or a handover of its
//! keys, and records it if so. A handover, which takes both shards'
//! quorums, it holds open until a proof of the giver's state shows whether
//! it was made.
//!
//! A change proves itself: its endorsements are a quorum of the committee
//! it follows, which the registry checks as it records it. So do a split
//! and a handover. So it takes the word of any member of the shard, and of none it
//! does not check.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_bft::dag::Weight;
use oleaph_bft::{
    Certified, Claim, Conveyance, Division, Reshaping, Settled, Signatures, Succession, Vouchers,
};
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_meta::global::{
    ConveyanceCertificate, DivisionCertificate, Mutation, Refusal, Registry, Standing,
};
use oleaph_net::{BftReplica, Quic, Wall};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::Outcome;

use crate::charter::Committees;
use crate::{Net, client};

/// Why a member of the registry's committee did not record a shard's
/// changes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(super) enum Unrecorded {
    /// The node keeps no replica of the registry.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The node is no member of the registry's committee.
    #[error("this node is no member of {0}'s committee")]
    Stranger(ShardId),
    /// What the registry holds does not read.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The registry did not take a change or a split, as it settled.
    #[error("the registry did not record {shard}'s change or split: {settled}")]
    Unsettled {
        /// The shard.
        shard: ShardId,
        /// How the change settled.
        settled: String,
    },
    /// The registry could not be asked.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// How many changes of one shard a round records at the most: the next goes
/// on.
const AT_ONCE: usize = 64;

/// Has this node's replica of `registry` record the committee changes of
/// every shard the registry records past the epoch it records them in,
/// and returns each shard and the change's epoch it recorded.
///
/// It learns them from this node's own replica of a shard, if it keeps
/// one whose changes chain from what the registry records, as far as
/// that replica went, or else from the shard's members, which it reaches through
/// `net` at the addresses the registry records.
///
/// # Errors
///
/// [`Unrecorded`]; what it recorded before stays recorded.
pub(super) async fn record(
    net: Net<'_>,
    committees: &Committees,
    registry: ShardId,
) -> Result<Vec<(ShardId, u64)>, Unrecorded> {
    let replica = committees
        .get(&registry)
        .ok_or(Unrecorded::NoReplica(registry))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unrecorded::Stranger(registry));
    }
    let shards = replica
        .read(|state| Registry::recorded_shards(state.kv()))
        .await??;
    let client = client(net);
    let mut recorded = Vec::new();
    for (shard, standing) in shards {
        let at = (standing.vouchers(), standing.peers());
        for succession in went_on(committees, &client, shard, at).await {
            let epoch = succession.epoch().get();
            enter(replica, shard, &Mutation::Change { shard, succession }).await?;
            recorded.push((shard, epoch));
        }
    }
    Ok(recorded)
}

/// How `shard` went on from the epoch that `vouchers` decided, whose members
/// listen at `peers` as far as known: as this node's own replica of it among
/// `committees` tells, if that is one of the same shard, or else as those
/// members tell `client`.
pub(super) async fn went_on(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    shard: ShardId,
    (vouchers, peers): (&Vouchers, &BTreeMap<NodeId, Peer>),
) -> Vec<Succession> {
    let own = committees
        .get(&shard)
        .and_then(|kept| kept.successions(vouchers.epoch(), AT_ONCE).ok())
        .filter(|own| Succession::chain(vouchers, own).is_ok());
    match own {
        Some(own) => own,
        None => client.successions(shard, vouchers, peers).await,
    }
}

/// Has this node's replica of `registry` record how its shards' spans
/// change, and returns the shards concerned, a handover's giver for both
/// its sides.
///
/// It records the splits and the handovers the shards' committees
/// endorsed, and what became of the handovers it holds open.
///
/// It records a split of a shard the registry records once a quorum of
/// the shard's committee endorsed it, if it splits the span the registry
/// records for the shard, and a handover once a quorum of either side's
/// did, if the registry opens it. It settles one by a proof of the giver's
/// state.
///
/// It learns of them as [`record`] learns of changes: from this node's
/// own replica of a shard, if it keeps one, or else from the shard's
/// members. The registry's own span never changes.
///
/// # Errors
///
/// [`Unrecorded`]; what it recorded before stays recorded.
pub(super) async fn reshape(
    net: Net<'_>,
    committees: &Committees,
    registry: ShardId,
) -> Result<Vec<ShardId>, Unrecorded> {
    let replica = committees
        .get(&registry)
        .ok_or(Unrecorded::NoReplica(registry))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unrecorded::Stranger(registry));
    }
    let shards = replica
        .read(|state| Registry::recorded_shards(state.kv()))
        .await??;
    let client = client(net);
    let mut changed = Vec::new();
    // What a quorum of one side of a handover endorsed, until the other's
    // did too.
    let mut sides: Vec<(ShardId, Conveyance, Signatures)> = Vec::new();
    for (shard, standing) in shards {
        if shard == registry {
            continue;
        }
        let own = committees.get(&shard);
        if let Some(proof) = settling(replica, own, &client, (shard, &standing)).await? {
            enter(replica, shard, &Mutation::Settle(Box::new(proof))).await?;
            changed.push(shard);
        }
        let reshaped = reshaped(committees, &client, (shard, &standing)).await;
        for (reshaping, signatures) in reshaped {
            match reshaping {
                Reshaping::Split(division) => {
                    let split = split(replica, shard, division, signatures);
                    changed.extend(split.await?);
                }
                Reshaping::Convey(conveyance) => sides.push((shard, conveyance, signatures)),
                Reshaping::Found(_) | _ => {}
            }
        }
    }
    for (giver, conveyance, by_giver) in &sides {
        let taken = sides.iter().find(|(shard, other, _)| {
            conveyance.giver() == *giver && conveyance.taker() == *shard && other == conveyance
        });
        let Some((_, _, by_taker)) = taken else {
            continue;
        };
        // One it opened already, or that is no longer to be, stays endorsed
        // until its shards' spans change.
        let opens = replica
            .read(|state| Registry::opens(state.kv(), conveyance).is_ok())
            .await?;
        if opens {
            let (by_giver, by_taker) = (by_giver.clone(), by_taker.clone());
            let opening = ConveyanceCertificate::new(conveyance.clone(), by_giver, by_taker);
            enter(replica, *giver, &Mutation::Convey(opening)).await?;
            changed.push(*giver);
        }
    }
    Ok(changed)
}

/// What a quorum of the committee of `shard`, which stands as `standing` says,
/// endorsed of its span or beside it, each with their signatures: as this
/// node's own replica of it among `committees` tells, or else as its members
/// tell `client`.
pub(super) async fn reshaped(
    committees: &Committees,
    client: &Client<Quic, Wall>,
    (shard, standing): (ShardId, &Standing),
) -> Vec<(Reshaping, Signatures)> {
    match committees.get(&shard) {
        Some(own) => own
            .reshaped()
            .into_iter()
            .filter_map(|each| each.open(shard, standing.vouchers()))
            .collect(),
        None => client.reshaped(shard, standing).await,
    }
}

/// Has `registry` record the split of `shard` that `division` is, which
/// `signatures`, a quorum of the shard's committee, endorsed, and returns
/// the shard if it did: a split it recorded already, which the shard did
/// not make yet, splits a span the registry no longer records.
async fn split(
    registry: &BftReplica,
    shard: ShardId,
    division: Division,
    signatures: Signatures,
) -> Result<Option<ShardId>, Unrecorded> {
    let span = registry
        .read(|state| Registry::span(state.kv(), shard))
        .await??;
    if !span.is_some_and(|span| division.splits(&span)) {
        return Ok(None);
    }
    let split = DivisionCertificate::new(division, signatures);
    enter(registry, shard, &Mutation::Split(split)).await?;
    Ok(Some(shard))
}

/// The proof that settles the handover `registry` holds open for `shard`
/// to give keys by, if it does and its state decides it by now: from
/// `own`, this node's replica of the shard, or else from its members.
async fn settling(
    registry: &BftReplica,
    own: Option<&Arc<BftReplica>>,
    client: &Client<Quic, Wall>,
    (shard, standing): (ShardId, &Standing),
) -> Result<Option<Certified>, Unrecorded> {
    let open = registry
        .read(|state| Registry::conveyance(state.kv(), shard))
        .await??;
    let Some(conveyance) = open.filter(|open| open.giver() == shard) else {
        return Ok(None);
    };
    let id = conveyance.id();
    let proof = match own {
        Some(own) => own.certify(&Claim::Txn(id), Weight::Quorum),
        None => client.stands(shard, standing, id).await,
    };
    let Some(proof) = proof else {
        return Ok(None);
    };
    let settles = registry
        .read(|state| Registry::settles(state.kv(), &proof, standing))
        .await?;
    Ok(settles.is_ok_and(|settles| settles).then_some(proof))
}

/// Has `registry` make `mutation`, of `shard`.
pub(super) async fn enter(
    registry: &BftReplica,
    shard: ShardId,
    mutation: &Mutation,
) -> Result<(), Unrecorded> {
    let command = mutation
        .encode()
        .map_err(|error| oleaph_consensus::Error::Failed(error.to_string().into()))?;
    let settled = registry.issue(command).await?;
    if let Settled::Applied(Applied::Data(Outcome::Committed(_))) = &settled {
        return Ok(());
    }
    Err(Unrecorded::Unsettled {
        shard,
        settled: format!("{settled:?}"),
    })
}
