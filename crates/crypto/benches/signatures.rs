//! What each signature algorithm costs: deriving a key from its seed,
//! signing 32-byte digests (what a vote, a WAL seal or an ingress
//! message signs), and checking that signature with a key already parsed,
//! as a committee holds its members' keys. LMS signs with a new leaf each
//! time, as a replica votes in a new view each time, and computes a
//! subtree once every 64 leaves.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oleaph_crypto::lms::{self, Height, Leaf};
use oleaph_crypto::{Algorithm, SigningKey, VerifyingKey};
use {
    aws_lc_rs as _, blake3 as _, ed25519_dalek as _, hbs_lms as _, k256 as _, ml_dsa as _,
    oleaph_codec as _, p256 as _, pkcs8 as _, proptest as _, sha2 as _, shake as _, slh_dsa as _,
    thiserror as _, zeroize as _,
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
        // ML-DSA's signing loop runs a different number of rounds for each
        // message, so one message would measure one draw of it.
        let digests: Vec<[u8; 32]> = (0..=u8::MAX).map(|first| [first; 32]).collect();
        let _: &mut _ = group.bench_function(BenchmarkId::new("sign", name), |b| {
            let mut next = digests.iter().cycle();
            b.iter(|| next.next().map(|digest| key.sign(black_box(digest))));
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

fn stateful(c: &mut Criterion) {
    let mut group = c.benchmark_group("lms");
    let key = lms::Secret::from_seed(&[1; 32], Height::H15);
    let public = key.public();
    let signature = key.sign(Leaf::new(0), &DIGEST);
    let _: &mut _ = group.bench_function("sign", |b| {
        let mut leaves = (0..Height::H15.leaves()).cycle();
        b.iter(|| {
            leaves
                .next()
                .map(|q| key.sign(Leaf::new(q), black_box(&DIGEST)))
        });
    });
    let _: &mut _ = group.bench_function("verify", |b| {
        b.iter(|| {
            signature
                .as_ref()
                .map(|signature| public.verify(Leaf::new(0), black_box(&DIGEST), signature))
        });
    });
    let _: &mut _ = group.bench_function("prepare-subtree", |b| {
        let mut leaves = (0..Height::H15.leaves()).step_by(64).cycle();
        b.iter(|| leaves.next().map(|q| key.prepare(Leaf::new(q))));
    });
    let _: &mut _ = group.sample_size(10);
    let _: &mut _ = group.bench_function("derive-h10", |b| {
        b.iter(|| lms::Secret::from_seed(black_box(&[1; 32]), Height::H10));
    });
    group.finish();
}

criterion_group!(benches, signatures, stateful);
criterion_main!(benches);
