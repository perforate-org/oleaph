//! What a large shard in pages costs at each step its size matters to:
//! filling it, checkpointing, measuring its footprint, finding its
//! middle, cutting it into chunks, and splitting it in two. Run with
//! `OLEAPH_LARGE_MIB` (default 256) for the size of the state, and
//! `OLEAPH_LARGE_VALUE` (default 512) for the bytes of each value.
#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "benchmark: a failure should panic, and it prints its timings"
)]

use std::time::{Duration, Instant};

use criterion as _;
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_storage::{Budget, Command, Cut, KvStateOn, Paged, Retention, Version, WriteBatch};
use proptest as _;

/// Keys per batch.
const BATCH: u64 = 1024;
/// Batches between checkpoints while filling.
const CHECKPOINT_EVERY: u64 = 64;

fn key(index: u64) -> Vec<u8> {
    [index.to_be_bytes(), [0; 8]].concat()
}

fn pages(dir: &std::path::Path) -> Paged {
    Paged::open(dir).unwrap()
}

/// Checkpoints `state`: how long it took to write the checkpoint, and
/// then to merge.
fn checkpoint(state: &mut KvStateOn<Paged>) -> (Duration, Duration) {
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
    let installed = start.elapsed();
    if let Some(merging) = checkpoints.merging() {
        checkpoints.install_merge(merging.write().unwrap()).unwrap();
    }
    (installed, start.elapsed().saturating_sub(installed))
}

/// The bytes of the files in `dir`.
fn on_disk(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum()
}

fn timed<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = run();
    println!("{what}: {:.2?}", start.elapsed());
    out
}

fn main() {
    let mib: u64 = std::env::var("OLEAPH_LARGE_MIB")
        .ok()
        .and_then(|mib| mib.parse().ok())
        .unwrap_or(256);
    let value: usize = std::env::var("OLEAPH_LARGE_VALUE")
        .ok()
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or(512);
    let keys = mib
        .saturating_mul(1 << 20)
        .checked_div(u64::try_from(value).unwrap())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut state = KvStateOn::on(pages(&dir.path().join("left")), Retention::default());
    let mut version = 0_u64;
    let (mut checkpointing, mut merging) = (Duration::ZERO, Duration::ZERO);
    timed(&format!("fill {mib} MiB ({keys} keys)"), || {
        for batch in 0..keys.div_ceil(BATCH) {
            let first = batch.saturating_mul(BATCH);
            let writes = (first..first.saturating_add(BATCH).min(keys))
                .fold(WriteBatch::new(), |writes, index| {
                    writes.put(key(index), vec![7; value])
                });
            version = version.saturating_add(1);
            let _outcome = state
                .apply(Version::new(version), Command::Kv(writes))
                .unwrap();
            if batch % CHECKPOINT_EVERY == CHECKPOINT_EVERY - 1 {
                let (written, merged) = checkpoint(&mut state);
                checkpointing = checkpointing.saturating_add(written);
                merging = merging.saturating_add(merged);
            }
        }
    });
    println!("  of which checkpoints: {checkpointing:.2?}, and merges: {merging:.2?}");
    let _last = timed("last checkpoint", || checkpoint(&mut state));
    println!("  on disk {} MiB", on_disk(&dir.path().join("left")) >> 20);
    let footprint = timed("footprint", || state.footprint().unwrap());
    println!("  footprint {} MiB", footprint.bytes() >> 20);
    let middle = timed("middle", || state.middle().unwrap().unwrap().into_owned());
    let chunks = timed("cut into chunks", || {
        let mut count = 0_u64;
        let mut after: Option<Vec<u8>> = None;
        while let Some((_, end)) = state.chunk_after(Cut::DEFAULT, after.as_deref()).unwrap() {
            count = count.saturating_add(1);
            after = Some(end);
        }
        count
    });
    println!("  {chunks} chunks");
    let right = timed("split off the right half", || {
        state
            .split_off(&middle, pages(&dir.path().join("right")))
            .unwrap()
    });
    drop(right);
}
