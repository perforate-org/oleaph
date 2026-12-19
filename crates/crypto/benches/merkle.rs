//! What the certified state tree costs a replica: writing a block's keys
//! into a tree that already holds many, and cutting a witness for one key,
//! by key count. Every replica of a Byzantine fault tolerant shard does
//! the first for every block it applies.

use std::collections::VecDeque;
use std::hint::black_box;
use std::ops::Bound;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oleaph_crypto::merkle::{Digest, Sealed, Tree};
use {
    aws_lc_rs as _, blake3 as _, ed25519_dalek as _, hbs_lms as _, k256 as _, ml_dsa as _,
    oleaph_codec as _, p256 as _, pkcs8 as _, proptest as _, sha2 as _, shake as _, slh_dsa as _,
    thiserror as _, zeroize as _,
};
#[cfg(feature = "ic")]
use {bls12_381 as _, sha2_bls as _};

/// The `index`-th key: 16 bytes, spread over the key space as hashed keys
/// would be.
fn key(index: u64) -> [u8; 16] {
    let spread = index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut key = [0; 16];
    key[..8].copy_from_slice(&spread.to_be_bytes());
    key[8..].copy_from_slice(&index.to_be_bytes());
    key
}

fn tree(keys: u64) -> Tree {
    let mut tree = Tree::new();
    for index in 0..keys {
        let _old = tree.insert(&key(index), Digest::of(&index.to_le_bytes()));
    }
    tree
}

/// Writes a block's 100 keys, the `round`-th block, into `held`, which
/// holds `keys` keys, and names the tree after it.
fn block(held: &mut Tree, keys: u64, round: u64) -> Digest {
    for write in 0..100 {
        let index = round
            .wrapping_mul(100)
            .wrapping_add(write)
            .checked_rem(keys)
            .unwrap_or(0);
        let _old = held.insert(&key(index), Digest::of(&round.to_le_bytes()));
    }
    held.root()
}

/// As [`block`], with the block's writes made in one batch.
fn batched(held: &mut Tree, keys: u64, round: u64) -> Digest {
    let mut batch = held.batch();
    for write in 0..100 {
        let index = round
            .wrapping_mul(100)
            .wrapping_add(write)
            .checked_rem(keys)
            .unwrap_or(0);
        let _old = batch.insert(&key(index), Digest::of(&round.to_le_bytes()));
    }
    drop(batch);
    held.root()
}

/// As [`batched`], then seals the tree and lets go of all but the last
/// 16 seals, as a replica keeps the trees of its last heights.
fn sealed(held: &mut Tree, seals: &mut VecDeque<Sealed>, keys: u64, round: u64) -> Digest {
    let root = batched(held, keys, round);
    seals.push_back(held.seal());
    if seals.len() > 16 {
        let _oldest: Option<Sealed> = seals.pop_front();
    }
    if let Some(first) = seals.front() {
        held.release(first);
    }
    root
}

/// A height as a replica applies one under load: `writes` keys spread at
/// random over the `keys` it holds, written in order in one batch, then
/// sealed as [`sealed`] does.
fn height(
    held: &mut Tree,
    seals: &mut VecDeque<Sealed>,
    (keys, writes): (u64, u64),
    round: u64,
) -> Digest {
    let mut chosen: Vec<[u8; 16]> = (0..writes)
        .map(|write| {
            let index = round
                .wrapping_mul(writes)
                .wrapping_add(write)
                .wrapping_mul(0xd6e8_feb8_6659_fd93)
                .checked_rem(keys)
                .unwrap_or(0);
            key(index)
        })
        .collect();
    chosen.sort_unstable();
    let mut batch = held.batch();
    for written in &chosen {
        let _old = batch.insert(written, Digest::of(&round.to_le_bytes()));
    }
    drop(batch);
    let root = held.root();
    seals.push_back(held.seal());
    if seals.len() > 16 {
        let _oldest: Option<Sealed> = seals.pop_front();
    }
    if let Some(first) = seals.front() {
        held.release(first);
    }
    root
}

/// [`height`] at the size a loaded replica met: 3400 writes into 434,000
/// keys.
fn heights(c: &mut Criterion) {
    let mut group = c.benchmark_group("merkle");
    let keys = 434_000_u64;
    let mut held = tree(keys);
    let mut seals: VecDeque<Sealed> = VecDeque::new();
    let _: &mut _ = group.bench_function("height of 3400 spread writes, sealed", |bench| {
        let mut round = 0_u64;
        bench.iter(|| {
            round = round.wrapping_add(1);
            black_box(height(&mut held, &mut seals, (keys, 3400), round))
        });
    });
    group.finish();
}

fn trees(c: &mut Criterion) {
    let mut group = c.benchmark_group("merkle");
    for keys in [10_000_u64, 100_000, 1_000_000] {
        let mut held = tree(keys);
        let _: &mut _ = group.bench_with_input(
            BenchmarkId::new("block of 100 writes", keys),
            &keys,
            |bench, keys| {
                let mut round = 0_u64;
                bench.iter(|| {
                    round = round.wrapping_add(1);
                    black_box(block(&mut held, *keys, round))
                });
            },
        );
        let _: &mut _ = group.bench_with_input(
            BenchmarkId::new("block of 100 writes in a batch", keys),
            &keys,
            |bench, keys| {
                let mut round = 0_u64;
                bench.iter(|| {
                    round = round.wrapping_add(1);
                    black_box(batched(&mut held, *keys, round))
                });
            },
        );
        let mut seals: VecDeque<Sealed> = VecDeque::new();
        let _: &mut _ = group.bench_with_input(
            BenchmarkId::new("block of 100 writes in a batch, the last 16 sealed", keys),
            &keys,
            |bench, keys| {
                let mut round = 0_u64;
                bench.iter(|| {
                    round = round.wrapping_add(1);
                    black_box(sealed(&mut held, &mut seals, *keys, round))
                });
            },
        );
        let one = key(keys >> 1);
        let _: &mut _ =
            group.bench_with_input(BenchmarkId::new("witness", keys), &held, |bench, held| {
                bench.iter(|| {
                    black_box(held.witness((Bound::Included(&one[..]), Bound::Included(&one[..]))))
                });
            });
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = trees, heights
}
criterion_main!(benches);
