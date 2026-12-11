//! What a quorum certificate costs with each signature algorithm a
//! consensus key may use: its size in a block, and the time a replica
//! takes to check it, by committee size. Every block carries its parent's
//! certificate, and every replica checks it. The throughput is in the
//! bytes of a proposal of an empty block, which carries one.
#![expect(
    clippy::unwrap_used,
    reason = "benchmark setup: a failure should panic"
)]

use std::collections::BTreeMap;
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oleaph_bft::{
    Block, BlockId, Certificate, Committee, Domain, Introductions, Justify, Message, Proposal,
    Time, View, Vote,
};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_shard::ShardId;
use {
    blake3 as _, futures_channel as _, futures_util as _, oleaph_codec as _, oleaph_itf as _,
    oleaph_storage as _, oleaph_wal as _, parking_lot as _, proptest as _, tempfile as _,
    thiserror as _,
};

/// The algorithms a consensus key may move to, and Ed25519, which it
/// uses today.
const ALGORITHMS: [Algorithm; 4] = [
    Algorithm::Ed25519,
    Algorithm::MlDsa65,
    Algorithm::MlDsa65Ed25519,
    Algorithm::SlhDsaSha2_128f,
];

/// A committee of `size` members whose keys use `algorithm`, its domain,
/// the certificate a quorum of it signs for a block, and the size of a
/// proposal of an empty block that extends it.
fn certified(algorithm: Algorithm, size: u64) -> (Committee, Domain, Justify, usize) {
    let keys: BTreeMap<NodeId, SigningKey> = (1..=size)
        .map(|node| {
            let seed = [u8::try_from(node).unwrap(); 32];
            (NodeId::new(node), SigningKey::from_seed(algorithm, seed))
        })
        .collect();
    let committee = Committee::new(
        keys.iter()
            .map(|(node, key)| (*node, key.verifying_key()))
            .collect(),
    )
    .unwrap();
    let domain = Domain::of(ShardId::new(1), &committee);
    let (view, block) = (View::new(7), BlockId::new([9; 32]));
    let signatures = keys
        .iter()
        .take(committee.quorum())
        .map(|(node, key)| {
            let vote = Vote::sign(key, domain, *node, view, block);
            (*node, vote.ballot().clone())
        })
        .collect();
    let justify = Justify::Certified(Certificate::new(view, block, signatures));
    let empty = Block::new(View::new(8), justify.clone(), Time::new(0), Vec::new());
    let (proposer, key) = keys.first_key_value().unwrap();
    let proposal = Proposal::sign(key, domain, *proposer, empty, None);
    let length = Message::Proposal(proposal).encode().unwrap().len();
    (committee, domain, justify, length)
}

fn certificates(c: &mut Criterion) {
    let mut group = c.benchmark_group("certificate");
    for size in [4_u64, 7, 13, 31] {
        for algorithm in ALGORITHMS {
            let (committee, domain, justify, length) = certified(algorithm, size);
            let introductions = Introductions::default();
            // Throughput in the proposal's bytes: the size it travels as.
            let _: &mut _ = group.throughput(Throughput::Bytes(u64::try_from(length).unwrap()));
            let _: &mut _ = group.bench_function(
                BenchmarkId::new(format!("verify/{}", algorithm.name()), size),
                |bench| {
                    bench.iter(|| black_box(&justify).verify(&committee, &introductions, domain));
                },
            );
        }
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20);
    targets = certificates
}
criterion_main!(benches);
