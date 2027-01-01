//! Keys, committees and signatures for tests of the registry: shared by
//! the tests of its rules (`global.rs`) and the replay of its model
//! (`trace.rs`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use oleaph_bft::dag::{
    Applied, Attested, Block, BlockHeader, Certificate as HeaderCertificate, Claims, Origin,
    Payload, Round,
};
use oleaph_bft::{
    Addressee, Certified, Change, Committee, Directory as _, Domain, Epoch, Ingress, Ledger,
    Listed, Nonce, Order, Settled, Signatures, SignedIngress, Time, Vouchers,
};
use oleaph_consensus::{NodeId, Peer};

use oleaph_crypto::{
    Algorithm, DualKey, DualSecret, DualSignature, Principal, ResistantKey, SigningKey,
};
use oleaph_meta::global::{Listings, Mutation, Pledge, PledgeCertificate};
use oleaph_shard::{Shard, ShardId, SpaceId};

/// The key of `node`, seeded by its id: the one it is enrolled under, and
/// the first it votes with.
pub(crate) fn key(node: u64) -> SigningKey {
    numbered(node, 0)
}

/// The keys `node` votes with, one after another.
pub(crate) fn keys(node: u64) -> impl Iterator<Item = SigningKey> {
    (0..=u8::MAX).map(move |nth| numbered(node, nth))
}

/// The keys made so far, by whose they are and which of theirs: a key takes
/// long to make, and a test asks for the same few over and over.
static MADE: Mutex<BTreeMap<(u64, u8), SigningKey>> = Mutex::new(BTreeMap::new());

/// The `nth` of the [`keys`] of `node`, from 0.
pub(crate) fn numbered(node: u64, nth: u8) -> SigningKey {
    let mut made = MADE.lock().unwrap();
    let key = made.entry((node, nth)).or_insert_with(|| make(node, nth));
    let key = key.clone();
    drop(made);
    key
}

fn make(node: u64, nth: u8) -> SigningKey {
    let mut seed = [u8::try_from(node).unwrap(); 32];
    seed[0] ^= nth;
    SigningKey::from_seed(Algorithm::MlDsa65, seed).repeatable()
}

/// The members of `committee` under the keys they vote with after those:
/// as they decide a shard split from theirs.
pub(crate) fn heirs(committee: &Committee) -> Committee {
    let members = committee.members().map(|member| {
        let now = committee.key(member).unwrap();
        let mut keys = keys(member.get()).map(|key| key.verifying_key());
        assert!(keys.any(|key| key == *now), "a key of the member's");
        (member, keys.next().unwrap())
    });
    Committee::new(members.collect()).unwrap()
}

/// The signatures of `signers`, members of `committee`, on `statement`,
/// each with the key the committee knows it by.
pub(crate) fn voted(committee: &Committee, signers: &[u64], statement: &[u8]) -> Signatures {
    let signed = voting(committee, signers).into_iter();
    Signatures::new(signed.map(|(member, key)| (member, key.sign(statement))))
}

/// The keys `committee` knows `members` of it by.
pub(crate) fn voting(committee: &Committee, members: &[u64]) -> BTreeMap<NodeId, SigningKey> {
    let key_of = |node: &u64| {
        let member = NodeId::new(*node);
        let now = committee.key(member).unwrap();
        let key = keys(*node).find(|key| key.verifying_key() == *now);
        (member, key.unwrap())
    };
    members.iter().map(key_of).collect()
}

/// The pledge of `node` to vote with `with` where it is seated next, signed
/// by `signer` in `domain`.
pub(crate) fn pledging(
    node: u64,
    with: &SigningKey,
    signer: &SigningKey,
    domain: Domain,
) -> Mutation {
    let pledge = Pledge::new(
        NodeId::new(node),
        ResistantKey::new(with.verifying_key()).unwrap(),
    );
    let signature = signer.sign(&pledge.statement(domain));
    Mutation::Pledge(PledgeCertificate::new(pledge, signature))
}

/// An operator's keys, kept apart from its nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Operator(DualSecret);

/// Where the signature of the operator seeded by `seed` on `message` is
/// kept once made. An SLH-DSA-SHA2-128s signature takes a fifth of a
/// second, and the tests, each a process of its own, sign the same
/// statements again and again; a kept one is as good as a new one.
fn kept(seed: &[u8; 32], message: &[u8]) -> PathBuf {
    let name = blake3::Hasher::new()
        .update(seed)
        .update(message)
        .finalize();
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("operator-signatures")
        .join(name.to_hex().as_str())
}

impl Operator {
    /// The operator seeded by `seed`.
    pub(crate) fn new(seed: u64) -> Self {
        Self(DualSecret::from_seed([u8::try_from(seed).unwrap(); 32]))
    }

    /// Its keys: making the SLH-DSA key takes a while, so a test makes
    /// each operator's once.
    pub(crate) fn verifying_key(&self) -> DualKey {
        static KEYS: LazyLock<Mutex<BTreeMap<[u8; 32], DualKey>>> =
            LazyLock::new(|| Mutex::new(BTreeMap::new()));
        let seed = self.0.to_seed();
        if let Some(key) = KEYS.lock().unwrap().get(&seed) {
            return key.clone();
        }
        let key = self.0.public();
        drop(KEYS.lock().unwrap().insert(seed, key.clone()));
        key
    }

    /// The principal its keys authenticate.
    pub(crate) fn principal(&self) -> Principal {
        self.verifying_key().principal()
    }

    /// Its signature on `message`.
    pub(crate) fn sign(&self, message: &[u8]) -> DualSignature {
        let path = kept(&self.0.to_seed(), message);
        if let Ok(text) = std::fs::read_to_string(&path) {
            return text.parse().unwrap();
        }
        let signature = self.0.sign(message);
        // Written aside and renamed, so no other test reads half of it.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let aside = path.with_extension(format!(
            "{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&aside, signature.to_string()).unwrap();
        std::fs::rename(&aside, &path).unwrap();
        signature
    }
}

/// A committee of `members`.
pub(crate) fn committee(members: &[u64]) -> Committee {
    let keys = members
        .iter()
        .map(|node| (NodeId::new(*node), key(*node).verifying_key()))
        .collect();
    Committee::new(keys).unwrap()
}

/// `members` in `epoch`, each on its own port of the loopback address.
pub(crate) fn change(epoch: u64, members: &[u64]) -> Change {
    let peers: BTreeMap<_, _> = members
        .iter()
        .map(|node| {
            let port = u16::try_from(*node).unwrap().checked_add(7000).unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            (
                NodeId::new(*node),
                Peer::new(addr, ResistantKey::new(key(*node).verifying_key()).unwrap()),
            )
        })
        .collect();
    Change::new(Epoch::new(epoch), committee(members), peers).unwrap()
}

/// The signatures of `signers` on `statement`.
pub(crate) fn signed(signers: &[u64], statement: &[u8]) -> Signatures {
    Signatures::new(
        signers
            .iter()
            .map(|node| (NodeId::new(*node), key(*node).sign(statement))),
    )
}

/// How `command`, signed by a client, settles in a block of its own of
/// the meta shard's `ledger`, decided in `view` by the committee of
/// `vouchers`.
pub(crate) fn settle(
    ledger: &mut Ledger,
    view: u64,
    command: Vec<u8>,
    vouchers: &Vouchers,
) -> Settled {
    let client = key(99);
    let nonce = Nonce::new(view.to_le_bytes().repeat(2).try_into().unwrap());
    let sender = Principal::of(&client.verifying_key());
    let ingress = Ingress::new(Time::new(5), nonce, sender, command);
    let shard = Shard::whole(SpaceId::DEFAULT, ShardId::META);
    let whom = Addressee::new(&shard, vouchers);
    let order = Order::Command(SignedIngress::sign(&client, &whom, ingress)).encode();
    let mut settled = ledger
        .advance(Time::ZERO, [order.as_slice()], vouchers)
        .unwrap();
    assert_eq!(settled.len(), 1, "one command");
    settled.pop().unwrap()
}

/// The headers of `attesters`, who vote with those keys, each of a block
/// that says in `domain` that its author applied `applied`.
pub(crate) fn attested(
    applied: Applied,
    attesters: BTreeMap<NodeId, SigningKey>,
    domain: Domain,
) -> HeaderCertificate {
    attested_at(Time::new(1), applied, attesters, domain)
}

/// The same, which they say at `time`.
pub(crate) fn attested_at(
    time: Time,
    applied: Applied,
    attesters: BTreeMap<NodeId, SigningKey>,
    domain: Domain,
) -> HeaderCertificate {
    let none = std::collections::BTreeSet::new();
    let blocks: Vec<Block> = attesters
        .into_iter()
        .map(|(member, key)| {
            let origin = Origin::new(member, Epoch::FIRST, Round::FIRST, time);
            let said = Attested::new(applied, applied);
            let header = BlockHeader::new(origin, &none, Claims::NONE, Payload::Empty, said);
            Block::sign(&key, domain, header, none.clone())
        })
        .collect();
    HeaderCertificate::of(applied, &blocks)
}

/// Proofs of what the meta shard's ledger `meta` lists for shard `here`,
/// which `attesters` say they applied, in `domain`.
pub(crate) fn listing(
    meta: &Ledger,
    here: ShardId,
    attesters: BTreeMap<NodeId, SigningKey>,
    domain: Domain,
) -> Listed {
    let applied = Applied::new(meta.height(), meta.attested());
    let certificate = attested(applied, attesters, domain);
    let proofs = Listings::new()
        .spans(here)
        .iter()
        .map(|span| Certified::new(meta.prove_keys(span).unwrap(), certificate.clone()))
        .collect();
    Listed::new(proofs).unwrap()
}
