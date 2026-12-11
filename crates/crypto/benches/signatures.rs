//! What each signature algorithm costs: deriving a key from its seed,
//! signing a 32-byte digest (what a vote, a WAL seal or an ingress
//! message signs), and checking that signature with a key already parsed,
//! as a committee holds its members' keys.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oleaph_crypto::{Algorithm, SigningKey, VerifyingKey};
use {
    aws_lc_rs as _, blake3 as _, ed25519_dalek as _, k256 as _, ml_dsa as _, oleaph_codec as _,
    p256 as _, proptest as _, sha2 as _, thiserror as _,
};
#[cfg(feature = "ic")]
use {bls12_381 as _, sha2_bls as _};

const DIGEST: [u8; 32] = [9; 32];

fn signatures(c: &mut Criterion) {
    let mut group = c.benchmark_group("signature");
    for algorithm in Algorithm::ALL {
        let key = SigningKey::from_seed(algorithm, [1; 32]);
        let public = key.verifying_key();
        let signature = key.sign(&DIGEST);
        let name = algorithm.name();
        let _: &mut _ = group.bench_function(BenchmarkId::new("derive", name), |b| {
            b.iter(|| SigningKey::from_seed(algorithm, black_box([1; 32])));
        });
        let _: &mut _ = group.bench_function(BenchmarkId::new("sign", name), |b| {
            b.iter(|| key.sign(black_box(&DIGEST)));
        });
        let _: &mut _ = group.bench_function(BenchmarkId::new("verify", name), |b| {
            b.iter(|| public.verify(black_box(&DIGEST), black_box(&signature)));
        });
        let _: &mut _ = group.bench_function(BenchmarkId::new("parse-key", name), |b| {
            b.iter(|| VerifyingKey::from_parts(algorithm, black_box(public.as_bytes())));
        });
    }
    group.finish();
}

criterion_group!(benches, signatures);
criterion_main!(benches);
