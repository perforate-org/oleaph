//! What a quorum certificate costs with each signature algorithm a
//! consensus key may use: its size in a block, and the time a replica
//! takes to check it, by committee size. Every block carries its parent's
//! certificate, and every replica checks it. The throughput is in the
//! bytes of a proposal of an empty block, which carries one. Beside the
//! algorithms, members with Ed25519 identity keys whose introduced LMS
//! keys sign the votes, with leaves.
#![expect(
    clippy::unwrap_used,
    reason = "benchmark setup: a failure should panic"
)]

use std::collections::BTreeMap;
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oleaph_bft::{
    Annals, Ballot, Block, BlockId, Certificate, Committee, Deed, Domain, Epoch, Introduction,
    Introductions, Justify, Mark, Message, Order, Proposal, Rank, Sign, Stage, Time, View, Vote,
};
use oleaph_consensus::NodeId;
use oleaph_crypto::lms::{self, Height};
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
            let vote = Vote::sign(key, domain, *node, (view, NOTARIZE, Mark::Fast), block);
            (*node, vote.ballot().clone())
        })
        .collect();
    let justify = Justify::Certified(fast(view, block, signatures));
    let empty = Block::new(
        (View::new(8), Rank::TOP),
        justify.clone(),
        Time::new(0),
        Vec::new(),
    );
    let (proposer, key) = keys.first_key_value().unwrap();
    let proposal = Proposal::sign(key, domain, *proposer, empty);
    let length = Message::Proposal(proposal).encode().unwrap().len();
    (committee, domain, justify, length)
}

/// The stage of the votes in the certificates: the top rank's
/// notarization.
const NOTARIZE: Stage = Stage::Notarize(Rank::TOP);

/// Whether `justify` checks out, with no top proposer known: its fast
/// votes unlock it alone.
fn verified(
    justify: &Justify,
    committee: &Committee,
    introductions: &Introductions,
    domain: Domain,
) -> bool {
    black_box(justify)
        .verify(committee, introductions, domain, None)
        .is_ok()
}

/// The notarization of `block` in `view` that `signatures`, fast votes
/// all, make: enough to unlock the block.
fn fast(view: View, block: BlockId, signatures: BTreeMap<NodeId, Ballot>) -> Certificate {
    let voters = signatures.keys().copied().collect();
    Certificate::new((view, NOTARIZE), block, signatures).marked(voters)
}

/// The view the LMS keys start in.
const SINCE: View = View::new(1);

/// A member's LMS key, which signs its votes from [`SINCE`].
struct Leaves(lms::Secret);

impl Sign for Leaves {
    fn ballot(&self, view: View, step: Deed, message: &[u8]) -> Ballot {
        let leaf = step.leaf(SINCE, view).unwrap();
        Ballot::Leaf {
            since: SINCE,
            signature: self.0.sign(leaf, message).unwrap(),
        }
    }
}

/// As [`certified`], for a committee of `size` members with Ed25519
/// identity keys whose LMS keys of `height` sign the votes, with the
/// introductions a replica checks them against.
fn leaf_certified(height: Height, size: u64) -> (Committee, Domain, Justify, usize, Introductions) {
    let keys: BTreeMap<NodeId, (SigningKey, Leaves)> = (1..=size)
        .map(|node| {
            let seed = [u8::try_from(node).unwrap(); 32];
            let identity = SigningKey::from_seed(Algorithm::Ed25519, seed);
            (
                NodeId::new(node),
                (identity, Leaves(lms::Secret::from_seed(&seed, height))),
            )
        })
        .collect();
    let committee = Committee::new(
        keys.iter()
            .map(|(node, (identity, _))| (*node, identity.verifying_key()))
            .collect(),
    )
    .unwrap();
    let domain = Domain::of(ShardId::new(1), &committee);
    let introduced = keys
        .iter()
        .map(|(node, (identity, leaves))| {
            let introduction =
                Introduction::sign(identity, domain, *node, SINCE, leaves.0.public());
            Order::Introduce(introduction).encode()
        })
        .collect();
    let mut annals = Annals::default();
    let holding = Block::new(
        (SINCE, Rank::TOP),
        Justify::Genesis,
        Time::new(0),
        introduced,
    );
    annals.record(&committee, domain, Epoch::FIRST, &holding);
    let (view, block) = (View::new(7), BlockId::new([9; 32]));
    let signatures = keys
        .iter()
        .take(committee.quorum())
        .map(|(node, (_, leaves))| {
            let vote = Vote::sign(leaves, domain, *node, (view, NOTARIZE, Mark::Fast), block);
            (*node, vote.ballot().clone())
        })
        .collect();
    let justify = Justify::Certified(fast(view, block, signatures));
    justify
        .verify(&committee, annals.introduced(), domain, None)
        .unwrap();
    let empty = Block::new(
        (View::new(8), Rank::TOP),
        justify.clone(),
        Time::new(0),
        Vec::new(),
    );
    let (proposer, (_, leaves)) = keys.first_key_value().unwrap();
    let proposal = Proposal::sign(leaves, domain, *proposer, empty);
    let length = Message::Proposal(proposal).encode().unwrap().len();
    (
        committee,
        domain,
        justify,
        length,
        annals.introduced().clone(),
    )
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
                    bench.iter(|| verified(&justify, &committee, &introductions, domain));
                },
            );
        }
        for height in [Height::H10, Height::H15] {
            let (committee, domain, justify, length, introductions) = leaf_certified(height, size);
            let _: &mut _ = group.throughput(Throughput::Bytes(u64::try_from(length).unwrap()));
            let _: &mut _ = group.bench_function(
                BenchmarkId::new(format!("verify/lms-{height:?}"), size),
                |bench| {
                    bench.iter(|| verified(&justify, &committee, &introductions, domain));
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
