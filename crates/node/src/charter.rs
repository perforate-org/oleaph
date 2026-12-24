//! This node's replicas of the BFT shards it is seated at.
//!
//! A [charter](oleaph_charter) names a shard and its first
//! committee: a [`Seat`] starts the node's replica of it, and [`Kin`]
//! those of the shards its splits make. Later the committee changes by
//! [proposals](proposal), and its terms by [amendments](amendment).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use oleaph_bft::dag::{Cadence, Config, Member};
use oleaph_bft::{Domain, Epoch, KeysIn, Ledger, Pace, Vouchers, Writers};
use oleaph_charter::{Charter, CharterError, Keeps, Problem};
use oleaph_crypto::{KeyPurpose, NodeSecret, Signature, SigningKey, Trust};
use oleaph_meta::NamespaceName;
use oleaph_meta::global::{Listings, Registry};
use oleaph_net::{BftReplica, Birth, Quic, Tidings, Wiring};
use oleaph_raft::{NodeId, Peer};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::KvState;

use crate::NodeError;

pub mod amendment;
pub mod lineage;
pub mod proposal;

/// This node's replicas of BFT shards, by shard.
pub type Committees = BTreeMap<ShardId, Arc<BftReplica>>;

/// A node seated in a charter's committee under its own keys.
#[derive(Debug)]
pub struct Seat<'secret> {
    charter: Charter,
    node: NodeId,
    secret: &'secret NodeSecret,
}

impl<'secret> Seat<'secret> {
    /// Seats node `node`, which `secret` signs for, at the shard of
    /// `charter`: in the first committee if the charter names it, or else
    /// as one a later committee holds, or will.
    ///
    /// # Errors
    ///
    /// When the charter names the node under other keys than `secret`
    /// derives.
    pub fn new(
        charter: Charter,
        node: NodeId,
        secret: &'secret NodeSecret,
    ) -> Result<Self, CharterError> {
        charter.check_keys(node, secret)?;
        Ok(Self {
            charter,
            node,
            secret,
        })
    }

    /// Starts the node's replica of the shard, with its journal in `dir`,
    /// reaching the others through `quic`, and telling `tidings`
    /// what its heights did. A replica that ran before goes on from
    /// what its journal holds. Returns the replica, and what a replica of
    /// a shard its splits make starts like.
    ///
    /// # Errors
    ///
    /// When the journal cannot be opened, or the state it kept does not
    /// decode, or there is no Tokio runtime.
    pub fn start(
        self,
        dir: &Path,
        quic: Quic,
        tidings: Tidings,
    ) -> Result<(Arc<BftReplica>, Kin), NodeError> {
        let charter = self.charter;
        let (shard, terms, pace) = (charter.shard(), charter.terms(), charter.pace());
        let (writers, trust) = (charter.writers().clone(), charter.trust().clone());
        let keys_in = charter.keys_in();
        let first = charter.first();
        let (committee, peers) = (first.committee().clone(), first.peers().clone());
        let (namespace, name) = charter
            .namespace()
            .map_or((NamespaceId::DEFAULT, None), |(id, name)| {
                (*id, Some(name.clone()))
            });
        let state = ShardState::new(Shard::whole(namespace, shard), KvState::default());
        let domain = Domain::of(shard, &committee);
        let key = self.secret.signing_key(KeyPurpose::Consensus);
        let kin = Kin {
            node: self.node,
            consensus: key.clone(),
            caller: self.secret.signing_key(KeyPurpose::Caller),
            writers: writers.clone(),
            trust: trust.clone(),
            name: name.clone(),
            quic: quic.clone(),
            tidings: tidings.clone(),
            pace,
            keys_in,
        };
        let vouchers = Vouchers::new(committee, domain);
        let config = Config::new(self.node, key, vouchers, Epoch::FIRST)
            .led_by_all()
            .paced(Cadence::default());
        let ledger = Ledger::new(state).on(terms).writers(writers).trust(trust);
        let ledger = named(ledger.keeping_in(keys_in), name.as_ref());
        let ledger = match charter.keeps() {
            Keeps::Registry => ledger.ruled(Arc::new(Registry::new(shard, first))),
            Keeps::Data | _ => ledger.listed(Arc::new(Listings::new())),
        };
        let member = open_member(dir, config, ledger, pace)?;
        let wiring = Wiring::new(quic, shard, kin.caller.clone(), tidings)?;
        Ok((wiring.start(member, peers, pace), kin))
    }
}

/// Takes the endorsement of node `id`, whose signature `signature` spells,
/// into `endorsements`, which held none of it before.
///
/// # Errors
///
/// When either does not read, or `endorsements` holds one of the node.
pub(crate) fn endorsement_line(
    endorsements: &mut BTreeMap<NodeId, Signature>,
    id: &str,
    signature: &str,
) -> Result<(), Problem> {
    let signer = id.parse().map_err(|_| Problem::Unreadable)?;
    let signature = signature.parse().map_err(|_| Problem::Unreadable)?;
    match endorsements.insert(signer, signature) {
        Some(_) => Err(Problem::SameSigner(signer)),
        None => Ok(()),
    }
}

/// The line that adds `signer`'s endorsement `signature` to a file.
#[must_use]
pub(crate) fn endorsement(signer: NodeId, signature: &Signature) -> String {
    format!("endorsement {} {signature}", signer.get())
}

/// How a node starts its replicas of the shards a chartered shard's
/// splits make.
///
/// Each runs under the node's own keys, lets the same writers write,
/// trusts the same keys, is of the same namespace and follows the registry, reaches its committee
/// through the same transport, and hands on the shards its own splits
/// make in the same way.
#[derive(Debug, Clone)]
pub struct Kin {
    node: NodeId,
    consensus: SigningKey,
    caller: SigningKey,
    writers: Writers,
    trust: Trust,
    name: Option<NamespaceName>,
    quic: Quic,
    tidings: Tidings,
    pace: Pace,
    keys_in: KeysIn,
}

impl Kin {
    /// Starts the node's replica of the shard `birth` names, with its
    /// journal in `dir`, reaching the members of its first committee at
    /// `peers`. A replica that ran before goes on from what its journal
    /// holds.
    ///
    /// # Errors
    ///
    /// When the registry listed no committee of the shard, or as
    /// [`Seat::start`].
    pub fn start(
        &self,
        birth: &Birth,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        let parted = birth.parted().clone();
        let shard = parted.shard();
        let vouchers = parted
            .vouchers()
            .cloned()
            .ok_or(NodeError::Unlisted(shard))?;
        let ledger = Ledger::born(parted).map_err(std::io::Error::from)?;
        self.run(ledger, &vouchers, dir, peers)
    }

    /// Starts the node's replica of `shard`, which a split made while
    /// the node took the state of the shard it split from past the split,
    /// blank, with `vouchers` its first committee, whose members are at
    /// `peers`, and its journal in `dir`.
    ///
    /// It takes the state at a checkpoint that committee certified. A
    /// replica that ran before goes on from what its journal holds.
    ///
    /// # Errors
    ///
    /// As [`Seat::start`].
    pub fn adopt(
        &self,
        shard: ShardId,
        vouchers: &Vouchers,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        self.run(Ledger::awaiting(shard), vouchers, dir, peers)
    }

    /// Starts the node's replica of the shard of `ledger`, from it, as its
    /// journal in `dir` goes on, deciding with the committee of
    /// `vouchers`, whose members are at `peers`.
    fn run(
        &self,
        ledger: Ledger,
        vouchers: &Vouchers,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        let shard = ledger.shard().id();
        let key = self.consensus.clone();
        let config = Config::new(self.node, key, vouchers.clone(), Epoch::FIRST)
            .led_by_all()
            .paced(Cadence::default());
        let ledger = ledger
            .writers(self.writers.clone())
            .trust(self.trust.clone())
            .keeping_in(self.keys_in)
            .listed(Arc::new(Listings::new()));
        let ledger = named(ledger, self.name.as_ref());
        let member = open_member(dir, config, ledger, self.pace)?;
        let (quic, tidings) = (self.quic.clone(), self.tidings.clone());
        let wiring = Wiring::new(quic, shard, self.caller.clone(), tidings)?;
        Ok(wiring.start(member, peers, self.pace))
    }
}

/// `ledger`, of the namespace called `name` if the charter names one, which
/// the requests its apps' callers sign have to be to.
fn named(ledger: Ledger, name: Option<&NamespaceName>) -> Ledger {
    match name {
        Some(name) => ledger.named(name.as_str()),
        None => ledger,
    }
}

/// Opens the member of `config` that keeps its blocks and the states of
/// `ledger` in `dir`, and asks again for what does not come within
/// `pace`. A member writes the states of checkpoints behind what it
/// applies, so that it never stops to; one that ran before goes on from
/// what it kept, and tells its node again of the shards the heights it
/// applies anew split off.
fn open_member(
    dir: &Path,
    config: Config,
    ledger: Ledger,
    pace: Pace,
) -> oleaph_wal::Result<Member> {
    // @ael-label bft-journal-checksummed
    Member::open(
        dir,
        oleaph_wal::Options::default(),
        config,
        ledger,
        pace.rank(),
    )
}
