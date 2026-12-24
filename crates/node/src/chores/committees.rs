//! What keeps the committees of BFT shards, and what the registries
//! record of them, going: each member does its part.

pub mod convey;
pub mod endorse;
pub mod errand;
pub mod follow;
mod pledge;
mod record;

use std::collections::BTreeSet;

use oleaph_net::{Quic, Store};
use oleaph_shard::ShardId;

use crate::charter::Committees;
use crate::charter::votes::Credentials;

/// Has the committee of each shard of `committees` endorse what it should,
/// and each registry record what it should.
///
/// A committee endorses members to replace, and, of a shard among
/// `divided`, splits. A registry records
/// the changes, splits and handovers its shards' committees endorsed, and
/// the key that the node of `credentials` votes with where it is seated
/// next. What does not come about is tried again on the next round.
pub async fn attend(
    (store, quic): (&Store, &Quic),
    committees: &Committees,
    divided: &BTreeSet<ShardId>,
    credentials: &Credentials,
) {
    for shard in committees.keys() {
        drop(endorse::replace(store, committees, quic, *shard).await);
        if divided.contains(shard) {
            drop(endorse::divide(store, committees, quic, *shard).await);
        }
        drop(record::record(store, committees, quic, *shard).await);
        drop(record::reshape(store, committees, quic, *shard).await);
        convey::keep_up(committees, *shard).await;
    }
    drop(pledge::pledge(store, committees, quic, credentials).await);
}
