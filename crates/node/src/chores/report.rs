//! Placement reports: every shard whose chores are a node's [`Duty`] (the
//! shards it leads, under Raft), told to the meta shard wherever writes to
//! it go, as a heartbeat.
//!
//! The registry keeps a report only when it is newer than what it records,
//! so reporting the same placement again changes nothing, and a report
//! that a leader change cut off is made again on the next beat.
//!
//! A beat also reports what the apps of each such shard spent there, when
//! that changed since the node last reported it.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Announcement, Day, Meta, MetaError, Placement, Spending};
use oleaph_net::{Quic, Store};
use oleaph_shard::ShardId;

/// How often a node reports the shards whose chores are its own.
pub const EVERY: Duration = Duration::from_secs(2);

/// What a node has yet to tell the meta shard: what it announces of
/// itself, and what it last told of the apps' spending on each shard.
#[derive(Debug, Default)]
pub struct Beats {
    unannounced: VecDeque<Announcement>,
    spent: BTreeMap<ShardId, Spending>,
}

impl Beats {
    /// A node that has yet to announce `unannounced`, and has told no
    /// spending.
    #[must_use]
    pub const fn new(unannounced: VecDeque<Announcement>) -> Self {
        Self {
            unannounced,
            spent: BTreeMap::new(),
        }
    }
}

/// Reports every shard but the meta shard whose chores are the [`Duty`] of
/// a replica of `store`, with what its apps spent there if that changed,
/// then what the node announces of itself.
///
/// Those are what the meta shard does not record yet, each taken off
/// `beats` once recorded. Reports go through the store's replica of the
/// meta shard and `ask`. The first failure ends the beat.
///
/// # Errors
///
/// When the store holds no replica of the meta shard, or a report fails.
pub async fn heartbeat(store: &Store, ask: &Quic, beats: &mut Beats) -> Result<(), Unreported> {
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Unreported::NoMeta)?;
    let meta = Meta::new(&meta, ask);
    // A replica that holds no state yet has no membership to lead.
    let leading = store
        .replicas()
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META && replica.duty() == Duty::Mine);
    let today = Day::today();
    for replica in leading {
        let _reported = meta.report(&Placement::of(&replica)).await?;
        let shard = replica.shard_id();
        let spending = replica.read_local(|state| {
            let kv = state.kv();
            let apps = kv.usage().map(|(app, spent)| (app.clone(), spent));
            Spending::new((state.shard().namespace(), shard), today, apps)
        });
        if beats.spent.get(&shard) != Some(&spending) {
            let _spent = meta.spend(spending.clone()).await?;
            let _was = beats.spent.insert(shard, spending);
        }
    }
    while let Some(announcement) = beats.unannounced.front().copied() {
        let _recorded = meta.announce(announcement).await?;
        let _announced = beats.unannounced.pop_front();
    }
    Ok(())
}

/// Why a beat reported nothing, or not everything.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unreported {
    /// The node holds no replica of the meta shard to find its leader by.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// A report failed.
    #[error(transparent)]
    Meta(#[from] MetaError),
}
