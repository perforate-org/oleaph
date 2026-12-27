//! What a height of commands of one key each costs on keys in files, by how
//! many there are and how many threads apply them.
#![expect(
    clippy::unwrap_used,
    reason = "benchmark setup: a failure should panic"
)]

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oleaph_crypto::merkle::Digest;
use oleaph_storage::{
    Command, Deadline, Fielded, FieldedState, History, KvStateOn, Noted, Notes, Retention, Version,
    WriteBatch,
};

/// As a node has it: what a thread frees that another made costs little.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// How many keys the state holds.
const KEYS: u64 = 400_000;

/// The digest of each key that changed, as a ledger is told.
#[derive(Default)]
struct Changed(Vec<(Vec<u8>, Option<Digest>)>);

impl Notes for Changed {
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Key(key, versions) = noted {
            let digest = versions.map(|versions| History::from(versions).digest());
            self.0.push((key.to_vec(), digest));
        }
    }

    fn join(&mut self, mut later: Self) {
        self.0.append(&mut later.0);
    }
}

/// The `at`th number of those that look like none before.
const fn mixed(at: u64) -> u64 {
    let mixed = at.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed ^ (mixed >> 31)
}

/// Keys of 16 bytes, each with a value of 100 bytes.
struct Held {
    state: FieldedState,
    version: u64,
}

impl Held {
    /// `count` commands that write a key each.
    fn commands(&mut self, count: u64) -> Vec<(Version, Command)> {
        let commands = (0..count).map(|_| {
            self.version = self.version.saturating_add(1);
            let key = mixed(mixed(self.version).checked_rem(KEYS).unwrap_or(0));
            let key = [key.to_be_bytes(), key.to_le_bytes()].concat();
            let batch = WriteBatch::new().put(key, [7; 100]);
            (Version::new(self.version), Command::Kv(batch))
        });
        commands.collect()
    }

    /// How long it took to apply `count` of them.
    fn height(&mut self, count: u64, hands: NonZeroUsize) -> Duration {
        let commands = self.commands(count);
        let mut changed = Changed::default();
        let moment = Deadline::from_millis(self.version);
        let start = Instant::now();
        let applied = self
            .state
            .apply_apart(moment, commands, hands, &mut changed);
        let _outcomes = applied.unwrap();
        self.state.forget_apart(hands, &mut changed).unwrap();
        start.elapsed()
    }
}

fn heights(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let state = KvStateOn::on(Fielded::new(dir.path()).unwrap(), Retention::default());
    let mut held = Held { state, version: 0 };
    for _ in 0..KEYS.div_ceil(500) {
        let _took = held.height(1000, NonZeroUsize::MIN);
    }
    let mut group = c.benchmark_group("height");
    for count in [256, 640, 3400] {
        for hands in [1, 2, 4] {
            let hands = NonZeroUsize::new(hands).unwrap();
            let id = BenchmarkId::new(hands.to_string(), count);
            let mut height = |times| (0..times).map(|_| held.height(count, hands)).sum();
            let _: &mut _ = group.bench_function(id, |bench| bench.iter_custom(&mut height));
        }
    }
    group.finish();
}

criterion_group!(benches, heights);
criterion_main!(benches);
