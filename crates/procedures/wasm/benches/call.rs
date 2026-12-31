//! What a procedure costs as a shard applies it: the stamina check of a
//! game, a read then an add when enough is left, as `oleaph-lua`'s
//! `call` bench runs it in Lua; a procedure that touches no key, the
//! cost of an instance alone; and one whose function calls itself 5,000
//! times. The shard keeps the body, as `EVALSHA`
//! finds a script's.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use oleaph_storage::{
    Call, Command, Digest, KvState, Language, Version, WriteBatch, group, interpret_with,
};
use oleaph_wasm::{Limits, Wasm};
use thiserror as _;
use wasmtime as _;

/// The procedures of `tests/guest/src/lib.rs`.
const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

/// A state whose counter of `k` holds more stamina than the benchmark
/// spends.
fn state() -> KvState {
    let mut state = KvState::default();
    let batch = WriteBatch::new().put(group::key(b"k", b"n"), i64::MAX.to_string().into_bytes());
    let _outcome = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
    state
}

fn procedures(criterion: &mut Criterion) {
    let Ok(wasm) = Wasm::new(Limits::default()) else {
        return;
    };
    let _given = interpret_with(Language::Wasm, Arc::new(wasm));
    let procedure = |procedure: &str, args: &[&[u8]]| {
        Call::procedure(
            Digest::component(GUEST),
            procedure.as_bytes().to_vec(),
            vec![b"k".to_vec()],
            args.iter().map(|arg| arg.to_vec()).collect(),
        )
    };
    for (name, call) in [
        ("spend", procedure("spend", &[b"10"])),
        ("echo", procedure("echo", &[b"a"])),
        ("deep", procedure("deep", &[b"5000"])),
    ] {
        let mut held = state();
        // The first call carries the body, which the shard keeps.
        let _kept = held
            .apply(
                Version::new(2),
                Command::Call(call.clone().with_body(GUEST.to_vec())),
            )
            .unwrap();
        let mut version = 2_u64;
        let _bench = criterion.bench_function(name, |bench| {
            bench.iter(|| {
                version = version.saturating_add(1);
                black_box(
                    held.apply(Version::new(version), Command::Call(call.clone()))
                        .unwrap(),
                )
            });
        });
    }
}

criterion_group!(benches, procedures);
criterion_main!(benches);
