//! How far the copies of buckets outside the cluster are, for whoever watches
//! the node: `oleaph keeper` makes them, and may have stopped unseen.

use std::ops::Bound;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{NamespaceName, Registry};
use oleaph_metrics::{Exposition, Label, Values};
use oleaph_net::{Replica, Store};
use oleaph_objects::{BucketName, PlaceName, Standing, standings};
use oleaph_shard::ShardId;

const ASKED: Values = Values::gauge(
    "oleaph_bucket_copy_asked",
    "1 for each place a bucket is to be copied to.",
);

const COPIED: Values = Values::gauge(
    "oleaph_bucket_copied_timestamp_seconds",
    "The moment that the last copy of a bucket at a place is of.",
);

/// How far the copies are that the shards this node of `store` leads know of,
/// as a page of metrics.
#[must_use]
pub fn metrics(store: &Store) -> String {
    let meta = store.inbox().replica(ShardId::META);
    let registry = meta.and_then(|meta| {
        let read = meta.read_local(|state| Registry::read(state.kv()));
        read.ok()
    });
    let mut told = Vec::new();
    for replica in store.replicas() {
        if replica.shard_id() == ShardId::META || replica.duty() != Duty::Mine {
            continue;
        }
        let namespace = replica.read_local(|state| state.shard().namespace());
        let mut named = registry.iter().flat_map(Registry::namespaces);
        let name = named.find(|(_, known)| known.id() == namespace);
        if let Some((name, _)) = name {
            told.extend(known(&replica).into_iter().map(|copy| (name.clone(), copy)));
        }
    }
    page(&told)
}

/// What the keys of `replica` say; nothing when they cannot be read.
fn known(replica: &Replica) -> Vec<(BucketName, PlaceName, Standing)> {
    let read = replica.read_local(|state| {
        standings(|from| {
            let mut entries = state.kv().range(Bound::Included(from), Bound::Unbounded);
            let first = entries.next().transpose()?;
            Ok::<_, <oleaph_storage::AnyMedium as oleaph_storage::Keys>::Error>(
                first.map(|(key, value)| (key.into_owned(), value.into_owned())),
            )
        })
    });
    read.unwrap_or_default()
}

/// The page that says what is `told`.
fn page(told: &[(NamespaceName, (BucketName, PlaceName, Standing))]) -> String {
    let mut out = Exposition::default();
    for (namespace, (bucket, place, standing)) in told {
        let labels = [
            Label::new("namespace", namespace),
            Label::new("bucket", bucket),
            Label::new("place", place),
        ];
        match standing {
            Standing::Asked => out.value(&ASKED, &labels, 1),
            Standing::Copied(through) => {
                out.value(&COPIED, &labels, through.millis().div_euclid(1000));
            }
            _ => {}
        }
    }
    out.into_text()
}
