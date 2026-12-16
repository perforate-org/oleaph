//! Byzantine fault tolerant consensus for OleaphDB's shards.
//!
//! A shard whose replicas are run by independent operators cannot trust
//! any one of them, as Raft trusts its leader. Here, as on the Internet
//! Computer's subnets, `n = 3f + 1` replicas decide every block, and up to
//! `f` of them may lie, stay silent or sign two things at once without the
//! others deciding differently.
//!
//! The protocol runs in rounds, as the Internet Computer's consensus does:
//!
//! - each [`View`] ranks up to [`Rank::COUNT`] proposers, drawn from the
//!   [`Committee`]'s members less those that the decided blocks'
//!   [`Schedule`] shows missed their last turn; each proposes one
//!   [`Block`] on a notarized block of the view before, the lower its
//!   rank the sooner;
//! - every replica shares notarization, a [`Vote`] of
//!   [`Stage::Notarize`] sent to every replica, for the block of the
//!   lowest rank it holds once that rank's turn came, and for no block
//!   of a higher rank after it; a quorum of shares for a block is a
//!   [`Certificate`] that notarizes it;
//! - as in Banyan, a replica's first share of a view is its fast vote
//!   ([`Mark::Fast`]), and a proposal of the top rank is its proposer's:
//!   `n - p` fast votes for a block of the top rank decide it in one round
//!   trip, with `p` the [`Tolerance`](oleaph_consensus::Tolerance)'s
//!   spare; a notarized block starts the next view once it is unlocked,
//!   when more than `f + p` fast votes ([`Support`]) show that no other
//!   block of its view can have been decided so;
//! - a replica that leaves a view on a block, having shared notarization
//!   for no other there, shares its finalization ([`Stage::Finalize`]);
//!   a quorum of those decides the block and its ancestors;
//! - a view that stalls sends again what it sent, and its proposers then
//!   propose even an empty block, to finalize the blocks before.
//!
//! A replica is a [`Core`]: a deterministic state machine that takes an
//! [`Event`] and returns a [`Step`]. It reads no clock and does no I/O, so
//! a simulation drives exactly the code a node runs. A step's messages
//! may include a share, which binds the replica never to share again for
//! that rank in that view, so they are handed over only once what the
//! event changed is durable: a [`Journal`] writes the step's records to a write-ahead log
//! and only then hands over its [`Effects`]. After a crash,
//! [`Journal::open`] reads them back into a [`Recovered`] replica, which
//! [`Core::recover`] restarts without sharing twice for a rank, and a
//! [`Ledger`] applies the decided blocks' commands to the shard's state.
//!
//! A [`Replica`] puts these together on a node: its [`Host`] carries the
//! messages and timers, and it is the shard's
//! [`Replicated`](oleaph_consensus::Replicated) replica, so the layers
//! above see a BFT shard as they see a Raft one.
//!
//! Every [`Interval`] of decided blocks, each replica names its state by a
//! [`StateRoot`], the root of its [`Manifest`], and shares a signed
//! [`Share`] of that [`Checkpoint`]. A quorum of equal shares is a
//! [`CheckpointCertificate`]: the committee's word for the shard's state at
//! that [`Height`]. A replica whose own checkpoint differs has applied the
//! same blocks to another state, and stops serving; one whose checkpoint
//! agrees keeps that state and lets its [`Journal`] forget every record
//! before it, so that it restarts from the certified state.
//!
//! Signatures are [`oleaph_crypto`]'s, tagged with their algorithm, so a
//! certificate is a set of signatures that can move to a post-quantum
//! algorithm as a whole.

mod attest;
mod chain;
mod checkpoint;
mod committee;
mod core;
pub mod dag;
mod rejection;
mod replica;
mod view;
mod wire;

pub use attest::{Attestation, Attesting, StateCertificate, Warrant};
pub use chain::block::{
    Block, Forgery, Ingress, IngressId, Nonce, Order, Proposal, SignedBatch, SignedIngress,
};
pub use chain::evidence::Equivocation;
pub use chain::vote::{
    Backing, Ballot, BlockId, Certificate, Deed, Introduction, Introductions, Justify, Mark, Seal,
    Sign, Stage, Support, Vote,
};
pub use checkpoint::{
    Boundary, Checkpoint, CheckpointCertificate, ChunkHash, Height, Interval, Manifest, Milestone,
    Share, StateRoot, Succession,
};
pub use committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, InvalidDomain, Ranking,
    Signatures, Unfit, Vouchers,
};
pub use core::{
    Act, Annals, Config, Core, DRIFT, Effects, Event, Forge, Forged, LAG, Message, OWN_TURNS, Pace,
    Recipe, Recovered, SPAN, Safety, Schedule, Step, TURNS, Timer, To, Track, Wait,
};
pub use rejection::Rejection;
pub use replica::{
    Admit, Certified, Claim, Grounds, Host, Journal, Keeping, Keys, LIFETIME, Ledger, Lookup,
    Outline, Proof, Receipt, Replica, Settled, Summary, Txn, Ungrounded, Unproved, Vouched, WINDOW,
    Writers,
};
pub use replica::{
    Amendment, AmendmentCertificate, Feed, Feeds, Grant, Granted, Peers, Setting, Terms,
};
pub use replica::{
    Asking, ImportId, ImportStep, Joining, Landing, Opening, STAGED_BYTES, Unimported,
};
pub use replica::{Directory, Entries, Listed, Listing, Parted, Unlisted};
pub use replica::{Disallowed, Rules};
pub use view::{Epoch, Rank, Time, View};

/// What the tests share: four members with keys from their ids, in one
/// domain.
#[cfg(test)]
mod fixture {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::{Shard, ShardState};

    use crate::chain::block::{Ingress, Nonce, Order, SignedIngress};

    use crate::chain::vote::BlockId;
    use crate::checkpoint::{
        Checkpoint, CheckpointCertificate, Height, Share, StateRoot, Succession, Tally,
    };
    use crate::committee::{
        Change, ChangeCertificate, Committee, Domain, Endorsement, Ranking, Vouchers,
    };
    use crate::view::{Epoch, Time, View};

    /// The domain every test signs in.
    pub(crate) const DOMAIN: Domain = Domain::new([1; 32]);

    /// The key of `node`, seeded by its id.
    pub(crate) fn key(node: u64) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [u8::try_from(node).unwrap(); 32])
    }

    /// The mint of `node`'s LMS keys, seeded by its id.
    pub(crate) fn mint(node: u64) -> oleaph_crypto::lms::Mint {
        oleaph_crypto::lms::Mint::new([u8::try_from(node).unwrap(); 32])
    }

    /// A short LMS key of `node` for `forge`, from `nonce`.
    pub(crate) fn forged(node: u64, forge: crate::core::Forge, nonce: u8) -> crate::core::Forged {
        let recipe = crate::core::Recipe::new([nonce; 16], oleaph_crypto::lms::Height::H5);
        crate::core::Forged::new(forge, recipe, recipe.make(&mint(node)))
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

    /// The proposers of `view` in [`committee`] by rank, with no turns
    /// on record.
    pub(crate) fn ranking(view: View) -> Ranking {
        committee().ranking(view)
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
        let mut tally = Tally::default();
        (1..=3)
            .find_map(|node| {
                let share = Share::sign(&key(node), domain, NodeId::new(node), checkpoint);
                tally.count(share, 3)
            })
            .unwrap()
    }
}
