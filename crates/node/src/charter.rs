//! This node's replicas of the BFT shards it is seated at.
//!
//! A [charter](oleaph_charter) names a shard and its first
//! committee: a [`Seat`] starts the node's replica of it, and [`Kin`]
//! those of the shards its splits make, or its committee founds beside it. Later the committee changes by
//! [proposals](proposal), and its terms by [amendments](amendment). The
//! registry learns of both by [registrations](registration). What a cluster
//! left founds a new one by a [restore], and a shard starts anew from its own
//! past by a [rewind].

use std::collections::BTreeMap;
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_allowance::Allowance;
use oleaph_bft::dag::{Cadence, Config, Member, Restart, Voter};
use oleaph_bft::{Epoch, KeysIn, Ledger, Pace, Running, Vouchers, Writers};
use oleaph_charter::{Charter, CharterError, Keeps, Problem};
use oleaph_crypto::{Signature, Trust};
use oleaph_levels::Release;
use oleaph_meta::SpaceName;
use oleaph_net::{BftReplica, Birth, Quic, Tidings, Wiring};
use oleaph_raft::{NodeId, Peer};
use oleaph_shard::ShardId;

use self::votes::Credentials;
use crate::NodeError;

pub mod amendment;
pub mod bodies;
pub mod chronicle;
pub mod directory;
pub mod founding;
pub mod lineage;
mod memory;
pub mod proposal;
pub mod registration;
pub(crate) mod registries;
pub mod restore;
pub mod rewind;
pub mod votes;

/// This node's replicas of BFT shards, by shard.
pub type Committees = BTreeMap<ShardId, Arc<BftReplica>>;

/// What of a node all its replicas of BFT shards share.
///
/// They sign with its credentials, reach the other nodes through its
/// transport, and tell it what their heights did. They keep of their keys in
/// memory what `allowance` allows them together.
#[derive(Debug, Clone)]
pub struct Hosting {
    credentials: Credentials,
    quic: Quic,
    tidings: Tidings,
    trail: Option<NonZeroU64>,
    allowance: Allowance,
    running: Running,
}

impl Hosting {
    /// Replicas of the node of `credentials`, which reach the others through
    /// `quic`, tell `tidings` what their heights did, and keep in memory what
    /// `allowance` allows.
    #[must_use]
    pub const fn new(
        credentials: Credentials,
        quic: Quic,
        tidings: Tidings,
        allowance: Allowance,
    ) -> Self {
        Self {
            credentials,
            quic,
            tidings,
            trail: None,
            allowance,
            running: Running::new(Release::OURS),
        }
    }

    /// The same, on a node that runs its release as `running` says, which its
    /// replicas tell the others.
    #[must_use]
    pub fn running(self, running: Running) -> Self {
        Self { running, ..self }
    }

    /// The same, whose replicas hold what they applied until the node has a
    /// record of it, up to `bytes`, if it keeps one.
    #[must_use]
    pub fn trailing(self, bytes: Option<NonZeroU64>) -> Self {
        Self {
            trail: bytes,
            ..self
        }
    }

    /// Checks that `charter` names the node by the transport key it holds.
    fn check(&self, charter: &Charter) -> Result<(), CharterError> {
        charter.check_transport(self.credentials.node(), self.credentials.transport())
    }

    /// As [`Seat::fits`], of the shard of `charter`.
    fn fits(&self, charter: &Charter) -> io::Result<bool> {
        let Some(key) = charter.first().committee().key(self.credentials.node()) else {
            return Ok(true);
        };
        let keyring = self.credentials.votes().of(charter.shard())?;
        keyring.fits(Epoch::FIRST, key)
    }

    /// Starts the replica of the shard of `ledger`, with its journal in
    /// `dir`, deciding with the committee of `vouchers`, whose members are at
    /// `peers`.
    fn run(
        &self,
        ledger: Ledger,
        vouchers: &Vouchers,
        dir: &Path,
        (peers, pace): (BTreeMap<NodeId, Peer>, Pace),
    ) -> Result<Arc<BftReplica>, NodeError> {
        let shard = ledger.shard().id();
        let keyring = self.credentials.votes().of(shard)?;
        let config = Config::follower(self.credentials.node(), vouchers.clone())
            .led_by_all()
            .paced(Cadence::default());
        let ledger = ledger.within(self.allowance.share()).running(self.running);
        let member = open_member(dir, Voter::new(config, keyring), &ledger, pace)?;
        let member = trailing(member, self.trail);
        let (quic, tidings) = (self.quic.clone(), self.tidings.clone());
        let wiring = Wiring::new(quic, shard, self.credentials.caller().clone(), tidings)?;
        Ok(wiring.start(member, peers, pace))
    }
}

/// A node seated in a charter's committee under its own keys.
#[derive(Debug, Clone)]
pub struct Seat {
    charter: Charter,
    path: PathBuf,
    kin: Kin,
}

impl Seat {
    /// Seats a node, whose replicas run on `hosting`, at the shard of
    /// `charter`, which was read at `path`: in the first committee if the
    /// charter names it, or else as one a later committee holds, or will.
    ///
    /// # Errors
    ///
    /// When the charter names the node under another transport key.
    pub fn new(charter: Charter, path: PathBuf, hosting: Hosting) -> Result<Self, CharterError> {
        hosting.check(&charter)?;
        let kin = Kin {
            keeps: charter.keeps().clone(),
            writers: charter.writers().clone(),
            trust: charter.trust().clone(),
            name: charter.space().map(|(_, name)| name.clone()),
            pace: charter.pace(),
            keys_in: charter.keys_in(),
            hosting,
        };
        Ok(Self { charter, path, kin })
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.charter.shard()
    }

    /// What a replica of a shard its splits make starts like.
    #[must_use]
    pub const fn kin(&self) -> &Kin {
        &self.kin
    }

    /// Whether the node holds the key the charter knows it by, or let it go
    /// since: one without it does not vote until the committee knows it by
    /// another.
    ///
    /// # Errors
    ///
    /// When the keys it votes with cannot be read, or its replica runs.
    pub fn fits(&self) -> io::Result<bool> {
        self.kin.hosting.fits(&self.charter)
    }

    /// Starts the node's replica of the shard, with its journal in `dir`. A
    /// replica that ran before goes on from what its journal holds, and
    /// otherwise from the state beside the charter, if that names one.
    ///
    /// # Errors
    ///
    /// When the journal or the keys it votes with cannot be opened, or
    /// the state it kept or starts from does not decode, or there is no Tokio
    /// runtime.
    pub fn start(&self, dir: &Path) -> Result<Arc<BftReplica>, NodeError> {
        let (charter, hosting) = (&self.charter, &self.kin.hosting);
        let founding = founding::state_of(charter, &self.path, hosting.credentials.node())?;
        let ledger = founding::ledger(charter, founding)?.keeping_in(charter.keys_in());
        let vouchers = founding::vouchers(charter);
        let peers = charter.first().peers().clone();
        hosting.run(ledger, &vouchers, dir, (peers, charter.pace()))
    }
}

/// The memory that the keys of a node's shards may take together: `told`
/// bytes, or else half of what the node may use, for all else it does takes
/// some too.
#[must_use]
pub fn allowance(told: Option<NonZeroU64>) -> Allowance {
    let limit = told.or_else(|| NonZeroU64::new(memory::usable()?.div_euclid(2)));
    limit.map_or_else(Allowance::default, |limit| Allowance::new(limit.get()))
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
/// splits make, or its committee founds beside it.
///
/// Each votes with keys of its own, keeps the same kind of thing, lets the same writers write,
/// trusts the same keys, is of the same space and follows the registry, reaches its committee
/// through the same transport, and hands on the shards its own splits
/// make in the same way.
#[derive(Debug, Clone)]
pub struct Kin {
    hosting: Hosting,
    keeps: Keeps,
    writers: Writers,
    trust: Trust,
    name: Option<SpaceName>,
    pace: Pace,
    keys_in: KeysIn,
}

impl Kin {
    /// What each of the shards keeps, as the chartered one does.
    #[must_use]
    pub const fn keeps(&self) -> &Keeps {
        &self.keeps
    }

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
        let ledger = Ledger::born(parted).map_err(io::Error::from)?;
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
        let ledger = ledger
            .writers(self.writers.clone())
            .trust(self.trust.clone())
            .keeping_in(self.keys_in);
        let ledger = founding::following(ledger, &self.keeps);
        let ledger = founding::named(ledger, self.name.as_ref());
        self.hosting.run(ledger, vouchers, dir, (peers, self.pace))
    }
}

/// Opens the member `voter`, which keeps its blocks and the states of
/// `ledger` in `dir`, and asks again for what does not come within `pace`. A member writes the states of checkpoints behind what it
/// applies, so that it never stops to; one that ran before goes on from
/// what it kept, and tells its node again of the shards the heights it
/// applies anew split off.
fn open_member(
    dir: &Path,
    voter: Voter,
    ledger: &Ledger,
    pace: Pace,
) -> oleaph_wal::Result<Member> {
    // @ael-label bft-journal-checksummed
    Restart::new(dir, &oleaph_wal::Options::default(), voter, ledger)
        .and_then(|restart| restart.member(pace.rank()))
}

/// `member`, which holds up to `trail` bytes of what it applied for the
/// node to record, if it is to.
fn trailing(member: Member, trail: Option<NonZeroU64>) -> Member {
    match trail {
        Some(bytes) => member.trailing(bytes.get()),
        None => member,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::{allowance, memory};

    #[test]
    fn keys_take_what_they_are_told_or_half_of_what_there_is() {
        let told = NonZeroU64::new(3 << 20);
        assert_eq!(allowance(told).limit(), 3 << 20);
        let half = memory::usable().unwrap().div_euclid(2);
        assert_eq!(allowance(None).limit(), half);
    }
}
