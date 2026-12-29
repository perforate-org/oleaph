//! Placement reports: every shard whose chores are a node's [`Duty`] (the
//! shards it leads, under Raft), told to the meta shard wherever writes to
//! it go, as a heartbeat.
//!
//! The registry keeps a report only when it is newer than what it records,
//! so reporting the same placement again changes nothing, and a report
//! that a leader change cut off is made again on the next beat.
//!
//! A beat also reports what the apps of each such shard spent there, when
//! that changed since the node last reported it. So it does what each replica
//! here, whether it leads its shard or not, [saw](Sighting) of the versions of
//! apps that are on their way: the meta shard stops one that fails too many as
//! it is told.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Announcement, Day, Meta, MetaError, Placement, Sighting, Spending};
use oleaph_net::{Quic, Replica, Store};
use oleaph_shard::ShardId;
use oleaph_storage::{AppName, Editions};

/// How often a node reports the shards whose chores are its own.
pub const EVERY: Duration = Duration::from_secs(2);

/// What a node has yet to tell the meta shard: what it announces of
/// itself, what it last told of the apps' spending on each shard, and what its
/// replica of each last saw of each version on its way.
#[derive(Debug, Default)]
pub struct Beats {
    unannounced: VecDeque<Announcement>,
    spent: BTreeMap<ShardId, Spending>,
    saw: BTreeMap<(ShardId, AppName), Sighting>,
}

impl Beats {
    /// A node that has yet to announce `unannounced`, and has told no
    /// spending.
    #[must_use]
    pub const fn new(unannounced: VecDeque<Announcement>) -> Self {
        Self {
            unannounced,
            spent: BTreeMap::new(),
            saw: BTreeMap::new(),
        }
    }

    /// Whether the replica of a shard last saw just `sighting` of an app, the
    /// two that `of` names.
    fn has_told(&self, of: &(ShardId, AppName), sighting: &Sighting) -> bool {
        self.saw.get(of) == Some(sighting)
    }
}

/// Reports every shard but the meta shard whose chores are the [`Duty`] of
/// a replica of `store`, then what the node announces of itself.
///
/// With a shard goes what its apps spent there, if that changed, and what
/// every replica saw of the versions on their way, if that changed. The
/// announcements are what the meta shard does not record yet, each taken off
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
    let mut saw = BTreeMap::new();
    let replicas = store.replicas().into_iter();
    for replica in replicas.filter(|replica| replica.shard_id() != ShardId::META) {
        // One that holds no state yet has no membership to lead.
        if replica.duty() == Duty::Mine {
            let _reported = meta.report(&Placement::of(&replica)).await?;
            let shard = replica.shard_id();
            let spending = replica.read_local(|state| {
                let kv = state.kv();
                let apps = kv.usage().map(|(app, spent)| (app.clone(), spent));
                Spending::new((state.shard().space(), shard), Day::today(), apps)
            });
            if beats.spent.get(&shard) != Some(&spending) {
                let _spent = meta.spend(spending.clone()).await?;
                let _was = beats.spent.insert(shard, spending);
            }
        }
        // Nor did it see anything.
        if !replica.is_initialized() {
            continue;
        }
        for sighting in sightings(&replica) {
            let of = (replica.shard_id(), sighting.of().1.clone());
            if !beats.has_told(&of, &sighting) {
                let _recorded = meta.sight(sighting.clone()).await?;
            }
            let _was = saw.insert(of, sighting);
        }
    }
    beats.saw = saw;
    while let Some(announcement) = beats.unannounced.front().cloned() {
        let _recorded = meta.announce(announcement).await?;
        let _announced = beats.unannounced.pop_front();
    }
    Ok(())
}

/// What `replica` saw of each version of an app that its shard gives to some
/// people.
fn sightings(replica: &Replica) -> Vec<Sighting> {
    replica.read_local(|state| {
        let (space, kv) = (state.shard().space(), state.kv());
        let saw = |(app, editions): (&AppName, &Editions)| {
            let candidate = editions.candidate()?;
            let (shard, told) = (replica.shard_id(), kv.told(app));
            Some(Sighting::new(
                shard,
                (space, app.clone()),
                &candidate,
                &told,
            ))
        };
        kv.apps().filter_map(saw).collect()
    })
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

#[cfg(test)]
mod tests {
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Candidate, Cohort, Digest, Share, Told};

    use super::*;

    #[test]
    fn what_a_replica_saw_is_told_once() {
        let of = (ShardId::FIRST, "shop".parse::<AppName>().unwrap());
        let sees = |turn| {
            let cohort = Cohort::new(turn, Share::EVERYBODY);
            let candidate = Candidate::new(Digest::component(b"new"), cohort);
            let app = (SpaceId::DEFAULT, of.1.clone());
            Sighting::new(of.0, app, &candidate, &Told::default())
        };
        let mut beats = Beats::default();
        assert!(!beats.has_told(&of, &sees(1)));
        let _first = beats.saw.insert(of.clone(), sees(1));
        assert!(beats.has_told(&of, &sees(1)));
        assert!(!beats.has_told(&of, &sees(2)), "that is another");
    }
}
