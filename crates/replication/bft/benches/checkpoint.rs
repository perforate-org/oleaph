//! What a checkpoint costs a replica whose blocks wrote all over its keys,
//! by key count: naming them for those that take them, and setting apart
//! what changed, which stop it, and writing that down, which does not.
#![expect(
    clippy::unwrap_used,
    reason = "benchmark setup: a failure should panic"
)]

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oleaph_crypto::merkle::{Digest, Tree, Twig};
use oleaph_storage::{
    Command, Fielded, FieldedState, Housing as _, KvStateOn, Retention, Version, WriteBatch,
};
use {
    blake3 as _, futures_channel as _, futures_util as _, lara_graph as _, oleaph_bft as _,
    oleaph_codec as _, oleaph_consensus as _, oleaph_graph as _, oleaph_itf as _,
    oleaph_shard as _, oleaph_wal as _, parking_lot as _, proptest as _, tempfile as _,
    thiserror as _,
};

/// How many keys the blocks between two checkpoints write.
const WRITTEN: u64 = 100_000;

/// How many bytes of keys a subtree handed over holds at most, about.
const GRAIN: u64 = 262_144;

/// Keys of 16 bytes, each with a value of 64 bytes, and the tree over them.
struct Held {
    state: FieldedState,
    tree: Tree,
    keys: u64,
    version: u64,
}

impl Held {
    fn new(dir: &Path, keys: u64) -> Self {
        let state = KvStateOn::on(Fielded::new(dir).unwrap(), Retention::default());
        let mut held = Self {
            state,
            tree: Tree::new(),
            keys,
            version: 0,
        };
        for block in 0..keys.div_ceil(1000) {
            held.write((0..1000).map(|key| block.saturating_mul(1000).saturating_add(key)));
        }
        held
    }

    /// Writes the keys of the numbers `keys`.
    fn write(&mut self, keys: impl Iterator<Item = u64>) {
        self.version = self.version.saturating_add(1);
        let mut tree = self.tree.batch();
        let content = Digest::of(&self.version.to_be_bytes());
        let batch = keys.fold(WriteBatch::new(), |batch, key| {
            let key = Digest::of(&key.to_be_bytes()).as_bytes()[..16].to_vec();
            let _old = tree.insert(&Fielded::label(&key), content);
            batch.put(key, [7; 64])
        });
        drop(tree);
        let written = self
            .state
            .apply(Version::new(self.version), Command::Kv(batch));
        let _outcome = written.unwrap();
    }

    /// Writes what the blocks between two checkpoints do, all over.
    fn blocks(&mut self) {
        for block in 0..WRITTEN.div_ceil(1000) {
            let seed = self.version.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ block;
            let keys = self.keys;
            self.write((0..1000_u64).map(|at| {
                let mixed = seed.wrapping_add(at).wrapping_mul(0xD6E8_FEB8_6659_FD93);
                (mixed ^ (mixed >> 32)).checked_rem(keys).unwrap_or(0)
            }));
        }
    }

    fn cut(&self) -> Vec<Twig> {
        let ends = self.tree.ends(&Fielded::label(&[])).unwrap();
        let cut = |first: &[u8], last: &[u8]| self.state.extent(first, last) > GRAIN;
        self.tree.twigs(ends, cut).unwrap()
    }

    /// How long it took to go on after a checkpoint, and to write it.
    fn checkpoint(&mut self) -> (Duration, Duration) {
        self.blocks();
        let start = Instant::now();
        let twigs = black_box(self.cut());
        let shelving = self.state.shelving().unwrap();
        let stopped = start.elapsed();
        drop(twigs);
        let behind = Instant::now();
        let shelved = shelving.write().unwrap();
        let written = behind.elapsed();
        self.state.shelved(&shelved);
        self.state.tidy(&[shelved.shelf()]).unwrap();
        (stopped, written)
    }
}

fn checkpoints(c: &mut Criterion) {
    let mut group = c.benchmark_group("checkpoint");
    for keys in [100_000_u64, 1_000_000] {
        let dir = tempfile::tempdir().unwrap();
        let mut held = Held::new(dir.path(), keys);
        let _: &mut _ = group.bench_function(BenchmarkId::new("stop", keys), |bench| {
            bench.iter_custom(|times| (0..times).map(|_| held.checkpoint().0).sum());
        });
        let _: &mut _ = group.bench_function(BenchmarkId::new("write", keys), |bench| {
            bench.iter_custom(|times| (0..times).map(|_| held.checkpoint().1).sum());
        });
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = checkpoints
}
criterion_main!(benches);
