use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_consensus::NodeId;
use oleaph_shard::NamespaceId;

use super::Scripted;
use crate::Direct;
use crate::remote::{Chunk, Reply};
use crate::shards::Error;
use crate::shards::pauses::TRIES;

/// A shard held by one node, which a client knows once it looked `looks`
/// times, and a chunk that the node takes.
fn young(looks: usize) -> (Scripted, Chunk) {
    let chunk = Chunk::new(b"body".to_vec()).unwrap();
    let node = NodeId::new(1);
    let shards = Scripted {
        readiness: Some(BTreeMap::from([(node, parking_lot::Mutex::default())])),
        witnesses: Some(BTreeMap::from([(node, Reply::Held(chunk.name()))])),
        unplaced: parking_lot::Mutex::new(looks),
        ..Scripted::default()
    };
    (shards, chunk)
}

#[test]
fn a_chunk_waits_for_a_young_cluster_to_tell_who_holds_the_shard() {
    for looks in [0, 1, TRIES - 1] {
        let (shards, chunk) = young(looks);
        let held = Direct::new(&shards).hold(NamespaceId::DEFAULT, b"k", &chunk);
        assert_eq!(held.now_or_never().unwrap(), Ok(chunk.name()));
        assert_eq!(shards.pauses.lock().len(), looks, "no longer than it takes");
    }
    let (shards, chunk) = young(TRIES);
    let held = Direct::new(&shards).hold(NamespaceId::DEFAULT, b"k", &chunk);
    let never = Err(Error::Unmapped(NamespaceId::DEFAULT));
    assert_eq!(held.now_or_never().unwrap(), never, "not forever");
}
