//! Placement reports: every shard whose chores are a node's [`Duty`] (the
//! shards it leads, under Raft), told to the meta shard wherever writes to
//! it go, as a heartbeat.
//!
//! The registry keeps a report only when it is newer than what it records,
//! so reporting the same placement again changes nothing, and a report
//! that a leader change cut off is made again on the next beat.
//!
//! A beat also reports what the apps of each such shard spent there, when
//! that changed since the node last reported it, and which image each
//! replica here has on the disk, whoever leads its shard: the meta shard
//! learns by them which old versions of apps no replica runs again.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use oleaph_consensus::{Duty, NodeId, Replicated as _};
use oleaph_meta::{Announcement, Day, ImageReport, Meta, MetaError, Placement, Spending};
use oleaph_net::{Quic, Replica, Store};
use oleaph_shard::ShardId;
use oleaph_storage::Revision;

/// How often a node reports the shards whose chores are its own.
pub const EVERY: Duration = Duration::from_secs(2);

/// What a node has yet to tell the meta shard: what it announces of
/// itself, and what it last told of the apps' spending on each shard and
/// of its images.
#[derive(Debug, Default)]
pub struct Beats {
    unannounced: VecDeque<Announcement>,
    spent: Told<Spending>,
    images: Told<ImageReport>,
}

/// What a node last told the meta shard of each shard.
#[derive(Debug)]
struct Told<T>(BTreeMap<ShardId, T>);

impl<T> Default for Told<T> {
    fn default() -> Self {
        Self::nothing()
    }
}

impl<T> Told<T> {
    const fn nothing() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: PartialEq> Told<T> {
    /// Whether the meta shard is yet to record `news` of `shard`.
    fn lacks(&self, shard: ShardId, news: &T) -> bool {
        self.0.get(&shard) != Some(news)
    }

    /// The meta shard recorded `news` of `shard`.
    fn hold(&mut self, shard: ShardId, news: T) {
        let _was = self.0.insert(shard, news);
    }
}

impl Beats {
    /// A node that has yet to announce `unannounced`, and has told no
    /// spending and no image.
    #[must_use]
    pub const fn new(unannounced: VecDeque<Announcement>) -> Self {
        Self {
            unannounced,
            spent: Told::nothing(),
            images: Told::nothing(),
        }
    }
}

/// Reports what this node has to tell the meta shard.
///
/// That is every shard but the meta shard whose chores are the [`Duty`] of
/// a replica of `store`, with what its apps spent there if that changed,
/// then the image each replica has on the disk if that changed, and what the
/// node announces of itself.
///
/// The last are what the meta shard does not record yet, each taken off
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
            Spending::new((state.shard().space(), shard), today, apps)
        });
        if beats.spent.lacks(shard, &spending) {
            let _spent = meta.spend(spending.clone()).await?;
            beats.spent.hold(shard, spending);
        }
    }
    let node = store.id();
    for replica in store.replicas() {
        let shard = replica.shard_id();
        if let Some(image) = image(node, &replica)
            && beats.images.lacks(shard, &image)
        {
            let _recorded = meta.announce(Announcement::Image(image.clone())).await?;
            beats.images.hold(shard, image);
        }
    }
    while let Some(announcement) = beats.unannounced.front().cloned() {
        let _recorded = meta.announce(announcement).await?;
        let _announced = beats.unannounced.pop_front();
    }
    Ok(())
}

/// What `node` tells of the image of `replica`, once the shard's apps ever
/// changed: until then no image is past any version.
fn image(node: NodeId, replica: &Replica) -> Option<ImageReport> {
    let footing = replica
        .footing()
        .filter(|footing| footing.revision() > Revision::default())?;
    let placement = Placement::new(
        footing.shard().clone(),
        footing.replicas().clone(),
        footing.membership(),
    );
    Some(ImageReport::new(node, footing.revision(), placement))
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
    use super::{Revision, ShardId, Told, image};
    use crate::chores::install::discard::tests::{founded, leading};

    #[test]
    fn the_meta_shard_lacks_what_it_was_not_told() {
        let [three, four] = [3, 4].map(ShardId::new);
        let mut told = Told::default();
        assert!(told.lacks(three, &1));
        told.hold(three, 1);
        assert!(!told.lacks(three, &1));
        assert!(told.lacks(three, &2), "a later one");
        assert!(told.lacks(four, &1), "another shard's");
    }

    #[tokio::test]
    async fn a_shard_whose_apps_never_changed_has_no_image_to_tell_of() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _server) = founded(dir.path());
        let first = leading(&store, ShardId::FIRST).await;
        let footing = first.footing().unwrap();
        assert_eq!(footing.revision(), Revision::default());
        assert!(image(store.id(), &first).is_none());
    }
}
