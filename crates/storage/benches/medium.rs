//! What keeping a state's keys in pages costs against keeping them in
//! memory, by key count: applying a batch, reading a key, taking a
//! checkpoint of the pages a batch dirtied, and opening the state again,
//! from its checkpoint in pages or from its chunks in memory.
#![expect(
    clippy::unwrap_used,
    reason = "benchmark setup: a failure should panic"
)]

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oleaph_codec::Reader;
use oleaph_crypto as _;
use oleaph_storage::{
    Budget, Command, Cut, KvState, KvStateOn, Medium, Paged, Retention, Sure as _, Version,
    WriteBatch,
};
use proptest as _;

/// Keys per batch.
const BATCH: u64 = 1024;

/// The key of `index`: 16 bytes, its first 8 the index big-endian.
fn key(index: u64) -> Vec<u8> {
    [index.to_be_bytes(), [0; 8]].concat()
}

/// The batch of `BATCH` keys from `first`, each with a value of 64 bytes.
fn batch(first: u64) -> WriteBatch {
    (first..first.saturating_add(BATCH)).fold(WriteBatch::new(), |batch, index| {
        batch.put(key(index), [0; 64])
    })
}

/// Fresh pages under `dir`.
fn pages(dir: &Path) -> Paged {
    Paged::open(dir).unwrap()
}

/// `state` filled with `keys` keys, a batch to a version.
fn filled<M: Medium>(mut state: KvStateOn<M>, keys: u64) -> KvStateOn<M> {
    for chunk in 0..keys.div_ceil(BATCH) {
        let _outcome = state
            .apply(
                Version::new(chunk.saturating_add(1)),
                Command::Kv(batch(chunk.saturating_mul(BATCH))),
            )
            .unwrap();
    }
    state
}

/// Checkpoints the pages of `state` with its head as meta; returns how
/// long freezing, writing and installing took.
fn checkpoint(state: &mut KvStateOn<Paged>) -> Duration {
    let mut head = Vec::new();
    state.encode_head(&mut head).unwrap();
    let start = Instant::now();
    let _settled = state.settle_keys(Budget::ALL).unwrap();
    let mut checkpoints = state.checkpoints().unwrap();
    let written = checkpoints
        .freeze(head, &oleaph_graph::Partitions::default())
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    checkpoints.install(written).unwrap();
    if let Some(merging) = checkpoints.merging() {
        checkpoints.install_merge(merging.write().unwrap()).unwrap();
    }
    start.elapsed()
}

/// Applies one more batch to `state`, after its last version.
fn apply_next<M: Medium>(state: &mut KvStateOn<M>, next: &mut u64) {
    *next = next.saturating_add(1);
    let _outcome = state
        .apply(
            Version::new(*next),
            Command::Kv(batch(next.saturating_mul(BATCH))),
        )
        .unwrap();
}

/// How long checkpointing after each of `iterations` more batches took.
fn checkpoint_batches(state: &mut KvStateOn<Paged>, next: &mut u64, iterations: u64) -> Duration {
    let mut took = Duration::ZERO;
    for _ in 0..iterations {
        apply_next(state, next);
        took = took.saturating_add(checkpoint(state));
    }
    took
}

fn media(c: &mut Criterion) {
    for keys in [100_000_u64, 1_000_000] {
        let dir = tempfile::tempdir().unwrap();
        let mut memory = filled(KvState::default(), keys);
        let mut paged = filled(KvStateOn::on(pages(dir.path()), Retention::default()), keys);
        let _first = checkpoint(&mut paged);
        let mut next = keys.div_ceil(BATCH);

        let mut group = c.benchmark_group(format!("medium/{keys}"));
        let _: &mut _ = group.throughput(Throughput::Elements(BATCH));
        let _: &mut _ = group.bench_function("apply/memory", |bench| {
            let mut at = next;
            bench.iter(|| apply_next(&mut memory, &mut at));
        });
        let _: &mut _ = group.bench_function("apply/pages", |bench| {
            bench.iter(|| apply_next(&mut paged, &mut next));
        });
        let _: &mut _ = group.throughput(Throughput::Elements(1));
        let probe = key(keys >> 1);
        let _: &mut _ = group.bench_function("get/memory", |bench| {
            bench.iter(|| black_box(memory.get(&probe).sure().is_some()));
        });
        let _: &mut _ = group.bench_function("get/pages", |bench| {
            bench.iter(|| black_box(paged.get(&probe).unwrap().is_some()));
        });
        let _: &mut _ = group.throughput(Throughput::Elements(BATCH));
        let _: &mut _ = group.bench_function("checkpoint a batch/pages", |bench| {
            bench.iter_custom(|iterations| checkpoint_batches(&mut paged, &mut next, iterations));
        });
        let _: &mut _ = group.throughput(Throughput::Elements(keys));
        let chunks: Vec<Vec<u8>> = {
            let mut head = Vec::new();
            memory.encode_head(&mut head).unwrap();
            let mut chunks = vec![head];
            for chunk in memory.chunks(Cut::DEFAULT) {
                let mut bytes = Vec::new();
                chunk.sure().encode(&mut bytes).unwrap();
                chunks.push(bytes);
            }
            chunks
        };
        let _: &mut _ = group.bench_function(BenchmarkId::new("open", "memory"), |bench| {
            bench.iter(|| {
                let mut parts = chunks.iter().map(|chunk| Reader::new(chunk));
                let mut head = parts.next().unwrap();
                black_box(KvState::assemble(&mut head, parts).unwrap().version())
            });
        });
        let _last = checkpoint(&mut paged);
        let mut head = Vec::new();
        paged.encode_head(&mut head).unwrap();
        drop(paged);
        let _: &mut _ = group.bench_function(BenchmarkId::new("open", "pages"), |bench| {
            bench.iter(|| {
                let reopened = KvStateOn::reopen(&mut Reader::new(&head), pages(dir.path()));
                black_box(reopened.unwrap().version())
            });
        });
        group.finish();
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = media
}
criterion_main!(benches);
