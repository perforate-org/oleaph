//! What the apps that ran on the node logged, kept on its disk, and told to
//! those who may see it.

mod answering;
mod tidying;

use std::io;
use std::path::Path;
use std::sync::Arc;

use oleaph_bft::{Residence, Tenancy, Tenant};
use oleaph_consensus::Replicated as _;
use oleaph_logs::{Limits, Logs, Place};
use oleaph_net::Replicas;
use oleaph_shard::ShardId;
use oleaph_storage::{Prefix, Scribe};

pub(super) use self::answering::Answering;
pub(super) use self::tidying::{make_room, tidy};
use crate::chores::balance::fare::size_of_disk;

/// Where the logs of apps lie, within the directory of a node.
const APPS: [&str; 2] = ["logs", "apps"];
/// The part of the disk that logs may take: one of this many.
const SHARE: u64 = 10;

/// The logs in `dir`, the directory of the node of this process: the shards it
/// holds log there from now on, until what this gives is dropped.
///
/// # Errors
///
/// When they cannot be opened.
pub(super) fn open(dir: &Path) -> io::Result<Arc<Logs>> {
    let limits = Limits::default();
    let part = size_of_disk(dir).and_then(|bytes| bytes.checked_div(SHARE));
    let limits = part.map_or(limits, |part| limits.within(part));
    let logs = Arc::new(Logs::open(dir.join(APPS.join("/")), limits)?);
    let scribe: Arc<dyn Scribe> = Arc::<Logs>::clone(&logs);
    // Another node of this process may keep them already, in a test.
    let _taken = oleaph_storage::log_with(Arc::downgrade(&scribe));
    Ok(logs)
}

/// What the replica of `committees` that knows of `place`, the area of a space,
/// keeps of it: one that gave the space away does until it erases it.
async fn whose(committees: &Replicas, place: &Place) -> Option<Tenancy> {
    let Place::Area { shard, .. } = place else {
        return None;
    };
    let tenant = tenant_in(place)?;
    let replica = committees.all().remove(&ShardId::new(*shard))?;
    let read = replica.read(move |state| {
        let residence = Residence::of(state.kv(), tenant).ok()??;
        residence.whose().cloned()
    });
    read.await.ok().flatten()
}

/// The space that `place` is of a shard that many share, if it is one's.
fn tenant_in(place: &Place) -> Option<Tenant> {
    let Place::Area { prefix, .. } = place else {
        return None;
    };
    Tenant::placed(&Prefix::new(prefix.as_ref()))
}
