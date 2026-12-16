//! What a script costs as a shard applies it: the stamina check of a
//! game, `GET` then `DECRBY` when enough is left, run as `EVALSHA` and
//! as `FCALL` against one key that never runs out.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use oleaph_lua::{Limits, Lua51};
use oleaph_storage::{
    Call, Command, Digest, KvState, Language, Version, WriteBatch, interpret_with,
};
use proptest as _;
use serde as _;
use serde_json as _;

const SPEND: &str = "local v = tonumber(redis.call('GET', KEYS[1]) or '0')
if v >= tonumber(ARGV[1]) then return redis.call('DECRBY', KEYS[1], ARGV[1]) end
return -1";

const LIBRARY: &str = "#!lua name=stamina
redis.register_function('spend', function(keys, args)
local v = tonumber(redis.call('GET', keys[1]) or '0')
if v >= tonumber(args[1]) then return redis.call('DECRBY', keys[1], args[1]) end
return -1
end)";

/// A state whose key `k` holds more stamina than the benchmark spends.
fn state() -> KvState {
    let mut state = KvState::default();
    let batch = WriteBatch::new().put(b"k".to_vec(), i64::MAX.to_string().into_bytes());
    let _outcome = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
    state
}

fn spend(criterion: &mut Criterion) {
    let _given = interpret_with(Language::Lua, Arc::new(Lua51::new(Limits::default())));
    let keys = vec![b"k".to_vec()];
    let args = vec![b"10".to_vec()];
    let script = Call::new(Digest::of(SPEND.as_bytes()), keys.clone(), args.clone())
        .with_body(SPEND.as_bytes().to_vec());
    let function = Call::function(
        Digest::of(LIBRARY.as_bytes()),
        b"spend".to_vec(),
        keys,
        args,
    )
    .with_body(LIBRARY.as_bytes().to_vec());
    for (name, call) in [("evalsha", script), ("fcall", function)] {
        let mut held = state();
        let mut version = 1_u64;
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

criterion_group!(benches, spend);
criterion_main!(benches);
