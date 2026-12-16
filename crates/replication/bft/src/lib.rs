//! Byzantine fault tolerant consensus for OleaphDB's shards.
//!
//! A shard whose replicas are run by independent operators cannot trust
//! any one of them, as Raft trusts its leader. Here, as on the Internet
//! Computer's subnets, `n = 3f + 1` replicas decide every block, and up to
//! `f` of them may lie, stay silent or sign two things at once without the
//! others deciding differently.
//!
//! The members of a [`Committee`] order commands on an uncertified DAG
//! of blocks, which [`dag`] holds: each member makes a block a round
//! that refers to earlier ones, and what the blocks refer to decides, in
//! order, which of them commit. A [`dag::Core`] is that consensus as a
//! deterministic state machine, which reads no clock and does no I/O, so
//! a simulation drives exactly the code a node runs; a [`dag::Member`]
//! keeps what the core decided durable and runs it; and a
//! [`dag::Replica`] puts these together on a node: its [`dag::Host`]
//! carries the messages and timers, and it is the shard's
//! [`Replicated`](oleaph_consensus::Replicated) replica, so the layers
//! above see a BFT shard as they see a Raft one.
//!
//! What commits makes heights: the commands of each, an [`Order`]
//! apiece, a [`Ledger`] applies to the shard's state at the [`Time`]
//! the height's blocks give it. Every [`Interval`] of heights the ledger
//! names its state by a [`StateRoot`], the root of its [`Manifest`],
//! and a member keeps that state to start again from, or to hand to a
//! member that fell behind. The members sign what their ledgers hold in
//! the headers of their blocks, so `f + 1` headers that say the same are
//! the committee's word for the shard's state ([`Warrant`]), which a
//! [`Certified`] read rests on.
//!
//! An [`Order::Change`] that a quorum of the committee endorsed ends
//! the [`Epoch`]: the committee it names decides from the next height.
//!
//! Signatures are [`oleaph_crypto`]'s, tagged with their algorithm, so a
//! certificate is a set of signatures that can move to a post-quantum
//! algorithm as a whole.

mod attest;
mod checkpoint;
mod committee;
pub mod dag;
mod header;
mod order;
mod rejection;
mod replica;
mod vertex;
mod view;
mod wire;

pub use attest::{Attestation, Attesting, StateCertificate, Warrant};
pub use checkpoint::{
    BlockId, Boundary, Checkpoint, CheckpointCertificate, ChunkHash, Height, Interval, Manifest,
    Milestone, Share, StateRoot, Succession,
};
pub use committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, InvalidDomain, Signatures,
    Unfit, Vouchers,
};
pub use order::{Forgery, Ingress, IngressId, Nonce, Order, SignedBatch, SignedIngress};
pub use rejection::Rejection;
pub use replica::{
    Admit, Annals, Certified, Claim, Grounds, Keys, LIFETIME, Ledger, Lookup, Outline, Proof,
    Receipt, Settled, Summary, Ungrounded, Unproved, Vouched, WINDOW, Writers,
};
pub use replica::{
    Amendment, AmendmentCertificate, Feed, Feeds, Grant, Granted, Peers, Setting, Terms,
};
pub use replica::{
    Asking, ImportId, ImportStep, Joining, Landing, Opening, STAGED_BYTES, Unimported,
};
pub use replica::{Directory, Entries, Listed, Listing, Parted, Unlisted};
pub use replica::{Disallowed, Rules};
pub use view::{Epoch, Pace, Rank, Time, View};

/// What the tests share: four members with keys from their ids, in one
/// domain.
#[cfg(test)]
mod fixture {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::{Shard, ShardState};

    use crate::order::{Ingress, Nonce, Order, SignedIngress};

    use crate::checkpoint::BlockId;
    use crate::checkpoint::{
        Checkpoint, CheckpointCertificate, Height, Share, StateRoot, Succession,
    };
    use crate::committee::{Change, ChangeCertificate, Committee, Domain, Endorsement, Vouchers};
    use crate::view::{Epoch, Time, View};

    /// The commands of one height, and the ledger's time there, as a test
    /// hands them to a ledger.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Tick {
        time: Time,
        commands: Vec<Vec<u8>>,
    }

    impl Tick {
        /// `commands`, decided at the time before any.
        pub(crate) const fn untimed(commands: Vec<Vec<u8>>) -> Self {
            Self::at(Time::ZERO, commands)
        }

        /// `commands`, decided at `time`.
        pub(crate) const fn at(time: Time, commands: Vec<Vec<u8>>) -> Self {
            Self { time, commands }
        }

        /// The ledger's time at the height.
        pub(crate) const fn time(&self) -> Time {
            self.time
        }

        /// The commands, in order.
        pub(crate) fn commands(&self) -> impl Iterator<Item = &[u8]> {
            self.commands.iter().map(Vec::as_slice)
        }
    }

    /// The domain every test signs in.
    pub(crate) const DOMAIN: Domain = Domain::new([1; 32]);

    /// The key of `node`, seeded by its id.
    pub(crate) fn key(node: u64) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [u8::try_from(node).unwrap(); 32])
    }

    /// The key the tests' client signs with: post-quantum, as a ledger
    /// trusts by default.
    pub(crate) fn caller() -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [9; 32])
    }

    /// The key of another client, seeded by `seed`.
    pub(crate) fn client(seed: u64) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [u8::try_from(seed).unwrap(); 32])
    }

    /// The shard a default state holds.
    pub(crate) fn shard() -> Shard {
        ShardState::default().shard().clone()
    }

    /// `command`, from the tests' client, which expires at `expiry`.
    pub(crate) fn ingress(expiry: u64, nonce: u8, command: Vec<u8>) -> Ingress {
        let sender = Principal::of(&caller().verifying_key());
        Ingress::new(Time::new(expiry), Nonce::new([nonce; 16]), sender, command)
    }

    /// `ingress`, signed by the tests' client for [`shard`], as a block
    /// holds it.
    pub(crate) fn order(ingress: &Ingress) -> Vec<u8> {
        Order::Command(SignedIngress::sign(&caller(), &shard(), ingress.clone())).encode()
    }

    /// Nodes 1 to 4.
    pub(crate) fn committee() -> Committee {
        let members = (1..=4)
            .map(|node| (NodeId::new(node), key(node).verifying_key()))
            .collect();
        Committee::new(members).unwrap()
    }

    /// [`committee`], signing in [`DOMAIN`].
    pub(crate) fn vouchers() -> Vouchers {
        Vouchers::new(committee(), DOMAIN)
    }

    /// Where each of `members` listens: on its own port of the loopback
    /// address, proving itself with its key.
    pub(crate) fn peers(members: &[u64]) -> BTreeMap<NodeId, Peer> {
        members
            .iter()
            .map(|node| {
                let port = u16::try_from(*node).unwrap().checked_add(7000).unwrap();
                let addr = SocketAddr::from(([127, 0, 0, 1], port));
                (
                    NodeId::new(*node),
                    Peer::new(addr, key(*node).verifying_key()),
                )
            })
            .collect()
    }

    /// The change to a committee of `members` in `epoch`, which nodes 1
    /// to 3 endorse in [`DOMAIN`].
    pub(crate) fn change_to(epoch: u64, members: &[u64]) -> ChangeCertificate {
        change_in(DOMAIN, epoch, members)
    }

    /// The change to a committee of `members` in `epoch`, which nodes 1
    /// to 3 endorse in `domain`.
    pub(crate) fn change_in(domain: Domain, epoch: u64, members: &[u64]) -> ChangeCertificate {
        let keys = members
            .iter()
            .map(|node| (NodeId::new(*node), key(*node).verifying_key()))
            .collect();
        let change = Change::new(
            Epoch::new(epoch),
            Committee::new(keys).unwrap(),
            peers(members),
        )
        .unwrap();
        let endorsements: Vec<_> = (1..=3)
            .map(|node| Endorsement::sign(&key(node), domain, NodeId::new(node), &change))
            .collect();
        ChangeCertificate::new(change, endorsements)
    }

    /// The epoch `change_to(epoch, members)` starts, after a checkpoint at
    /// `block` that nodes 1 to 3 certify in [`DOMAIN`].
    pub(crate) fn succession_to(epoch: u64, members: &[u64], block: BlockId) -> Succession {
        succession_in(DOMAIN, epoch, members, block)
    }

    /// The epoch `change_in(domain, epoch, members)` starts, after a
    /// checkpoint at `block` that nodes 1 to 3 certify in `domain`.
    pub(crate) fn succession_in(
        domain: Domain,
        epoch: u64,
        members: &[u64],
        block: BlockId,
    ) -> Succession {
        let change = change_in(domain, epoch, members);
        let end = Checkpoint::new(Height::new(1), block, View::new(1), StateRoot::new([6; 32]))
            .ending(domain.next(&change));
        Succession::new(change, certify_in(domain, end)).unwrap()
    }

    /// A certificate for `checkpoint`, signed by nodes 1 to 3.
    pub(crate) fn certify(checkpoint: Checkpoint) -> CheckpointCertificate {
        certify_in(DOMAIN, checkpoint)
    }

    /// A certificate for `checkpoint`, signed by nodes 1 to 3 in `domain`.
    pub(crate) fn certify_in(domain: Domain, checkpoint: Checkpoint) -> CheckpointCertificate {
        let signatures = (1..=3)
            .map(|node| {
                let share = Share::sign(&key(node), domain, NodeId::new(node), checkpoint);
                (NodeId::new(node), share.signature().clone())
            })
            .collect();
        CheckpointCertificate::new(checkpoint, signatures)
    }
}
