//! Byzantine fault tolerant consensus for Oleaph DB's shards.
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
//! the committee's word for the shard's state ([`dag::Certificate`]), which a
//! [`Certified`] read rests on.
//!
//! An [`Order::Change`] that a quorum of the committee endorsed ends
//! the [`Epoch`]: the committee it names decides from the next height.
//!
//! Signatures are [`oleaph_crypto`]'s, tagged with their algorithm, so a
//! certificate is a set of signatures that can move to a post-quantum
//! algorithm as a whole.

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

/// The level by which every committee does commands.
const LEVEL: oleaph_levels::Level = oleaph_levels::Level::FIRST;

pub use checkpoint::{ChunkHash, Height, Interval, Manifest, Milestone, StateRoot, Succession};
pub use committee::{
    Change, ChangeCertificate, Committee, Domain, Endorsement, InvalidDomain, NextKey, Signatures,
    Tenure, Unfit, Vouchers,
};
pub use dag::{Attesting, CHECKED_FOR, Onward, Presence};
pub use order::{
    Addressee, Consented, Conveyance, Division, Docket, Forgery, Founding, Ingress, IngressId,
    LINGER, Nonce, Order, Reshaping, SignedBatch, SignedIngress,
};
pub use rejection::{Fault, Rejection, Undone};
pub use replica::{
    Account, Awaited, Burden, Bygone, Credits, Deposit, Errand, Leaving, Meter, Move, Overdue,
    Prices, Quota, Residence, Roll, Shared, Standing, Stored, Strain, Tenancy, Tenant, Testimony,
    Till, Trace, Usage, second_of,
};
pub use replica::{
    Admit, Annals, Certified, Claim, DRIFT, Eve, Grounds, KEPT, Keys, LIFETIME, Ledger, Lookup,
    Outline, Proof, Receipt, SLOT, Settled, Summary, Ungrounded, Unproved, Vouched, WINDOW,
    Writers,
};
pub use replica::{
    Amendment, AmendmentCertificate, Feed, Feeds, Grant, Granted, Heir, Peers, Setting, Terms,
};
pub use replica::{
    Asking, ImportId, ImportStep, Joining, Landing, Opening, STAGED_BYTES, Unimported,
};
pub use replica::{Commission, Consignment, Delivered, Delivery, Pass, Sighting, Step};
pub use replica::{Directory, Entries, Fate, Listed, Listing, Parted, Unlisted, Unwhole, reunite};
pub use replica::{
    Disallowed, Due, Finding, Handler, Hearsay, Letter, Makeup, Posted, Posting, Proofs, Question,
    Reaps, Report, Rules, Sight, Turn,
};
pub use replica::{Enrolled, Publishers, Roster};
pub use replica::{KeysIn, Slack};
pub use view::{Epoch, Pace, Rank, Time};

/// What the tests share: four members with keys from their ids, in one
/// domain.
#[cfg(test)]
mod fixture {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;
    use std::path::Path;

    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, ResistantKey, SigningKey};
    use oleaph_shard::{Shard, ShardState};
    use oleaph_wal::Options;

    use crate::order::{Addressee, Ingress, Nonce, Order, SignedIngress};

    use crate::checkpoint::{Milestone, Succession};
    use crate::committee::{Change, ChangeCertificate, Committee, Domain, Endorsement, Vouchers};
    use crate::dag::{Journal, Keyring};
    use crate::view::{Epoch, Time};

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

    /// The key `node` votes with in the first epoch, seeded by its id.
    /// It signs alike each time, so that what tests make of it twice
    /// compares equal.
    pub(crate) fn key(node: u64) -> SigningKey {
        key_in(0, node)
    }

    /// The key `node` votes with in `epoch`. Nodes 1 to 4 sit in the first
    /// already, any other from the second on: with the first it drew.
    pub(crate) fn key_in(epoch: u64, node: u64) -> SigningKey {
        let drawn = epoch.saturating_sub(u64::from(node > 4));
        SigningKey::from_seed(Algorithm::MlDsa65Ed25519, secret(node, drawn)).repeatable()
    }

    /// The `drawn`th secret `node` draws, from 0.
    fn secret(node: u64, drawn: u64) -> [u8; 32] {
        let mut secret = [u8::try_from(node).unwrap(); 32];
        let (_, last) = secret.split_at_mut(24);
        last.iter_mut()
            .zip(drawn.to_le_bytes())
            .for_each(|(byte, drawn)| *byte ^= drawn);
        secret
    }

    /// The keys of `node`, kept in `dir`, which draws them as [`key_in`]
    /// has it: with the one for the epoch after there from the start.
    pub(crate) fn keyring(dir: &Path, node: u64) -> Keyring {
        let count = dir.join("drawn");
        let new = !count.exists();
        let mut asked = 0_u8;
        let source = move |bytes: &mut [u8]| {
            let Ok(bytes) = <&mut [u8; 32]>::try_from(&mut *bytes) else {
                // What it asks others with, and no key.
                asked = asked.wrapping_add(1);
                bytes.fill(asked);
                // Each member draws its own.
                let first = bytes.first_mut().unwrap();
                *first ^= u8::try_from(node).unwrap() << 4;
                return Ok(());
            };
            let drawn = std::fs::read(&count).map_or(0, |count| count.len());
            *bytes = secret(node, u64::try_from(drawn).unwrap());
            std::fs::write(&count, vec![0; drawn.saturating_add(1)])
        };
        let keyring = Keyring::open(&dir.join("votes"), source).unwrap();
        let mut keyring = keyring.repeatable();
        if new {
            let first = keyring.upcoming().unwrap().verifying_key();
            if node <= 4 {
                // A member has a journal before it sits anywhere.
                let _journal = Journal::open(dir.join("blocks"), Options::default()).unwrap();
                let _seated = keyring.enter(Epoch::FIRST, Some(&first)).unwrap();
                let _next = keyring.upcoming().unwrap();
            }
        }
        keyring
    }

    /// The word of each of `members` that it applied `ledger` by `time`:
    /// the headers of blocks they sign in `domain`, which carry and
    /// refer to nothing.
    pub(crate) fn certificate(
        ledger: &crate::Ledger,
        members: &[u64],
        domain: Domain,
        time: Time,
    ) -> crate::dag::Certificate {
        use crate::dag::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload, Round};
        let applied = Applied::new(ledger.height(), ledger.attested());
        let none = std::collections::BTreeSet::new();
        let blocks: Vec<Block> = members
            .iter()
            .map(|member| {
                let origin = Origin::new(NodeId::new(*member), Epoch::FIRST, Round::FIRST, time);
                let said = Attested::new(applied, applied);
                let header = BlockHeader::new(origin, &none, Claims::NONE, Payload::Empty, said);
                Block::sign(&key(*member), domain, header, none.clone())
            })
            .collect();
        crate::dag::Certificate::of(applied, &blocks)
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
        Order::Command(SignedIngress::sign(&caller(), &whom(), ingress.clone())).encode()
    }

    /// `commands`, each signed by the tests' client under a nonce of its own
    /// from `nonce`.
    pub(crate) fn tick(nonce: u8, commands: Vec<oleaph_storage::Command>) -> Tick {
        let orders = (nonce..)
            .zip(commands)
            .map(|(nonce, command)| {
                let bytes = command.encode().unwrap().payload().to_vec();
                order(&ingress(2, nonce, bytes))
            })
            .collect();
        Tick::untimed(orders)
    }

    /// Nodes 1 to 4.
    pub(crate) fn committee() -> Committee {
        let members = (1..=4)
            .map(|node| (NodeId::new(node), key(node).verifying_key()))
            .collect();
        Committee::new(members).unwrap()
    }

    /// Nodes 1 to 4 as they decide a shard split from theirs, each under a
    /// key of its own there.
    pub(crate) fn heirs() -> Committee {
        keyed([2; 4])
    }

    /// Nodes 1 to 4, each under the key it has in the epoch at its place.
    pub(crate) fn keyed(epochs: [u64; 4]) -> Committee {
        let members = (1..).zip(epochs);
        let keys = members.map(|(node, epoch)| {
            let key = key_in(epoch, node).verifying_key();
            (NodeId::new(node), key)
        });
        Committee::new(keys.collect()).unwrap()
    }

    /// A deal among [`committee`], of bytes that `seed` picks: its root, and
    /// whom each hand is for, in their order.
    pub(crate) fn dealt(seed: u64) -> (oleaph_beacon::Root, Vec<oleaph_beacon::Hand>) {
        let mut state = seed;
        let deal = oleaph_beacon::Deal::draw(committee().tolerance(), |bytes| {
            for byte in bytes {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                *byte = state.to_le_bytes()[7];
            }
            Some(())
        });
        let deal = deal.unwrap();
        (deal.root(), deal.into_hands())
    }

    /// [`committee`], signing in [`DOMAIN`].
    pub(crate) fn vouchers() -> Vouchers {
        Vouchers::new(Epoch::FIRST, committee(), DOMAIN)
    }

    /// Whom the tests' client signs for: [`shard`], kept by [`vouchers`].
    pub(crate) fn whom() -> Addressee {
        kept(&shard())
    }

    /// `shard`, kept by [`vouchers`].
    pub(crate) fn kept(shard: &Shard) -> Addressee {
        Addressee::new(shard, &vouchers())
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
                    Peer::new(addr, ResistantKey::new(key(*node).verifying_key()).unwrap()),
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
            .map(|node| (NodeId::new(*node), key_in(epoch, *node).verifying_key()))
            .collect();
        let change = Change::new(
            Epoch::new(epoch),
            Committee::new(keys).unwrap(),
            peers(members),
        )
        .unwrap();
        let endorsements: Vec<_> = (1..=3)
            .map(|node| {
                let now = key_in(epoch.saturating_sub(1), node);
                Endorsement::sign(&now, domain, NodeId::new(node), &change)
            })
            .collect();
        ChangeCertificate::new(change, endorsements)
    }

    /// The end of the epoch that decided in `domain`, on the word of
    /// `signers`, with the change of [`change_in`].
    pub(crate) fn closed_in(
        domain: Domain,
        epoch: u64,
        members: &[u64],
        signers: &[u64],
    ) -> Succession {
        closed_at(Milestone::NONE, domain, epoch, (members, signers))
    }

    /// The same, with the shard at `state` at its end.
    pub(crate) fn closed_at(
        state: Milestone,
        domain: Domain,
        epoch: u64,
        (members, signers): (&[u64], &[u64]),
    ) -> Succession {
        let change = change_in(domain, epoch, members).change().clone();
        let now = |node: &u64| key_in(epoch.saturating_sub(1), *node);
        let keys: Vec<_> = signers.iter().map(now).collect();
        let signers = signers.iter().map(|node| NodeId::new(*node)).zip(&keys);
        Succession::sign(change, state, domain, signers)
    }

    /// The end of the epoch that decided in [`DOMAIN`], on the word of
    /// nodes 1 to 3, with the change of [`change_to`].
    pub(crate) fn closed_to(epoch: u64, members: &[u64]) -> Succession {
        closed_in(DOMAIN, epoch, members, &[1, 2, 3])
    }
}
