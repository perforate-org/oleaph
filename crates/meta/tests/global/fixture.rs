//! Keys, committees and signatures for tests of the registry: shared by
//! the tests of its rules (`global.rs`) and the replay of its model
//! (`trace.rs`).

use std::collections::BTreeMap;
use std::net::SocketAddr;

use oleaph_bft::{
    Attestation, Block, Certified, Change, Committee, Directory as _, Domain, Epoch, Ingress,
    Justify, Ledger, Listed, Nonce, Order, Rank, Settled, Signatures, SignedIngress,
    StateCertificate, Time, View, Vouchers,
};
use oleaph_consensus::{NodeId, Peer};
use std::sync::{LazyLock, Mutex};

use oleaph_crypto::{Algorithm, DualKey, DualSecret, DualSignature, Principal, SigningKey};
use oleaph_meta::global::Listings;
use oleaph_shard::{NamespaceId, Shard, ShardId};

/// The key of `node`, seeded by its id.
pub(crate) fn key(node: u64) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65, [u8::try_from(node).unwrap(); 32])
}

/// An operator's keys, kept apart from its nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Operator(DualSecret);

/// Signatures by the seed of the operator who made each and the message.
type Signed = BTreeMap<([u8; 32], Vec<u8>), DualSignature>;

/// The signatures operators made so far, by seed and message: an
/// SLH-DSA-SHA2-128s signature takes a fifth of a second.
static SIGNED: LazyLock<Mutex<Signed>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

impl Operator {
    /// The operator seeded by `seed`.
    pub(crate) fn new(seed: u64) -> Self {
        Self(DualSecret::from_seed([u8::try_from(seed).unwrap(); 32]))
    }

    /// Its keys.
    pub(crate) fn verifying_key(&self) -> DualKey {
        self.0.public()
    }

    /// The principal its keys authenticate.
    pub(crate) fn principal(&self) -> Principal {
        self.verifying_key().principal()
    }

    /// Its signature on `message`.
    pub(crate) fn sign(&self, message: &[u8]) -> DualSignature {
        let at = (self.0.to_seed(), message.to_vec());
        if let Some(signature) = SIGNED.lock().unwrap().get(&at) {
            return signature.clone();
        }
        // Signing outside the lock lets other threads sign meanwhile.
        let signature = self.0.sign(message);
        drop(SIGNED.lock().unwrap().insert(at, signature.clone()));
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
                Peer::new(addr, key(*node).verifying_key()),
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
    let shard = Shard::whole(NamespaceId::DEFAULT, ShardId::META);
    let order = Order::Command(SignedIngress::sign(&client, &shard, ingress)).encode();
    let block = Block::new(
        (View::new(view), Rank::TOP),
        Justify::Genesis,
        Time::ZERO,
        vec![order],
    );
    let mut settled = ledger.apply(&block, vouchers);
    assert_eq!(settled.len(), 1, "one command");
    settled.pop().unwrap()
}

/// Proofs of what the meta shard's ledger `meta` lists for shard `here`,
/// which `attesters` attest in `domain`.
pub(crate) fn listed(meta: &Ledger, here: ShardId, attesters: &[u64], domain: Domain) -> Listed {
    let attested = (meta.height(), meta.attested());
    let attestations = attesters.iter().map(|node| {
        Attestation::sign(
            &key(*node),
            domain,
            NodeId::new(*node),
            attested,
            Time::new(1),
        )
    });
    let certificate = StateCertificate::of(attestations).unwrap();
    let proofs = Listings::new()
        .spans(here)
        .iter()
        .map(|span| Certified::new(meta.prove_keys(span), certificate.clone()))
        .collect();
    Listed::new(proofs).unwrap()
}
