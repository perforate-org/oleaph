//! Pledging the key this node votes with where it is seated next.
//!
//! A committee seats a standby node in a member's place under the key the
//! node pledged to the registry, and each key seats it once: a node that
//! holds a replica of any shard sees to it, now and then, that each
//! registry its shards follow, or keep, holds one that seated it nowhere
//! yet.

use std::collections::BTreeMap;

use oleaph_bft::Vouchers;
use oleaph_client::Signer;
use oleaph_consensus::Replicated as _;
use oleaph_meta::global::{Mutation, Pledge, Refusal, Standby};
use oleaph_net::{BftReplica, Quic, Store};
use oleaph_shard::ShardId;

use super::endorse::read;
use super::record;
use crate::args::seating::Seating;
use crate::charter::Committees;
use crate::charter::votes::Credentials;
use crate::client;

/// Why a registry does not hold the key a node votes with next.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(super) enum Unpledged {
    /// The key could not be drawn or kept.
    #[error(transparent)]
    Unkept(#[from] std::io::Error),
    /// The registry's keys do not read.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// No member of the registry reached proved its keys.
    #[error("no member of {0} proves what it holds of this node")]
    Unread(ShardId),
    /// The registry did not take the pledge.
    #[error("{0} did not take the pledge")]
    Untaken(ShardId),
    /// The registry could not be asked.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has each registry that a shard of `committees` follows, or keeps, hold
/// the key the node of `credentials` votes with where it is seated next.
///
/// A registry that does not record the node is left alone. Returns what
/// came of each. It asks the members of a registry that it is not a member of through
/// `quic`, as `store` knows them.
pub(super) async fn pledge(
    store: &Store,
    committees: &Committees,
    quic: &Quic,
    credentials: &Credentials,
) -> BTreeMap<ShardId, Result<(), Unpledged>> {
    // Any shard that follows a registry knows its members.
    let registries: BTreeMap<_, _> = committees
        .iter()
        .map(|(shard, replica)| {
            let terms = replica.terms();
            let following = terms.following();
            (following.map_or(*shard, |(registry, _)| registry), replica)
        })
        .collect();
    let mut asked = BTreeMap::new();
    for (registry, replica) in registries {
        let pledged = to(store, committees, quic, credentials, (replica, registry));
        drop(asked.insert(registry, pledged.await));
    }
    asked
}

/// Has `registry` hold the key, as the shard of `replica` follows it, or
/// keeps it: through this node's replica of it, where it has one. A shard that does neither records no node.
async fn to(
    store: &Store,
    committees: &Committees,
    quic: &Quic,
    credentials: &Credentials,
    (replica, registry): (&BftReplica, ShardId),
) -> Result<(), Unpledged> {
    let key = credentials.votes().next(Seating::Standby)?;
    let pledge = Pledge::new(credentials.node(), key);
    let client = client(store, quic).signing(Signer::key(credentials.caller().clone()));
    let (standby, vouchers): (Standby, Vouchers) =
        if let Some(vouchers) = replica.terms().believes(registry) {
            let spans = Standby::pledging(&pledge);
            let entries = read(committees, &client, (replica, registry), &spans)
                .await
                .ok_or(Unpledged::Unread(registry))?;
            (Standby::new(entries), vouchers.clone())
        } else {
            let own = replica.read(|state| Standby::kept(state.kv())).await??;
            (own, replica.vouchers())
        };
    if !standby.awaits(&pledge, &credentials.enrolment())? {
        return Ok(());
    }
    let certificate = credentials.certify(pledge, vouchers.domain());
    let mutation = Mutation::Pledge(certificate);
    let taken = if let Some(own) = committees.get(&registry) {
        record::enter(own, registry, &mutation).await.is_ok()
    } else {
        let command = mutation
            .encode()
            .map_err(|error| oleaph_consensus::Error::Failed(error.to_string().into()))?;
        let members = vouchers.committee().members().collect();
        client.enter(registry, &members, command).await
    };
    if taken {
        Ok(())
    } else {
        Err(Unpledged::Untaken(registry))
    }
}
