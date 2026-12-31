//! A replica: one node's copy of one shard, on `oleaph-cft`.

pub(crate) mod cft;
pub(crate) mod load;
pub(crate) mod txn;

use std::net::SocketAddr;

use oleaph_consensus::Role;
use oleaph_crypto::{KeyPurpose, NodeSecret};
use oleaph_metrics::{Exposition, Histograms, Label, Values};
use oleaph_shard::Reading;
use oleaph_storage::{AnyMedium, PagedError};

use crate::types::{NodeId, Peer, Recall};

/// Who a replica is: its id in the cluster and the secret its keys come
/// from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    id: NodeId,
    secret: NodeSecret,
    /// Where it listens, once it does.
    addr: Option<SocketAddr>,
}

impl Member {
    /// The member `id`, holding `secret`.
    #[must_use]
    pub const fn new(id: NodeId, secret: NodeSecret) -> Self {
        Self {
            id,
            secret,
            addr: None,
        }
    }

    /// The member, listening on `addr`: the others reach it at
    /// [`Member::peer`] of it.
    #[must_use]
    pub const fn at(mut self, addr: SocketAddr) -> Self {
        self.addr = Some(addr);
        self
    }

    /// How others reach it, once it listens.
    #[must_use]
    pub fn reached(&self) -> Option<Peer> {
        self.addr.map(|addr| self.peer(addr))
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Its secret.
    #[must_use]
    pub const fn secret(&self) -> &NodeSecret {
        &self.secret
    }

    /// How others reach it when it listens on `addr`.
    #[must_use]
    pub fn peer(&self, addr: SocketAddr) -> Peer {
        Peer::new(addr, self.secret.public_key(KeyPurpose::Transport))
    }
}

/// Where a replica stands, from its own point of view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    role: Role,
    term: u64,
    leader: Option<NodeId>,
    last_log: Option<u64>,
    applied: Option<u64>,
    snapshot: Option<u64>,
    recall: Recall,
}

impl Status {
    /// Whether its log still holds every entry it acknowledged.
    #[must_use]
    pub const fn recall(&self) -> Recall {
        self.recall
    }

    /// The role.
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// The current term.
    #[must_use]
    pub const fn term(&self) -> u64 {
        self.term
    }

    /// The leader this replica knows of.
    #[must_use]
    pub const fn leader(&self) -> Option<NodeId> {
        self.leader
    }

    /// The index of the last entry in the log.
    #[must_use]
    pub const fn last_log(&self) -> Option<u64> {
        self.last_log
    }

    /// The index of the last entry applied to the state machine.
    #[must_use]
    pub const fn applied(&self) -> Option<u64> {
        self.applied
    }

    /// The index of the last entry the stored snapshot holds, in whose
    /// place the log no longer has it.
    #[must_use]
    pub const fn snapshot(&self) -> Option<u64> {
        self.snapshot
    }
}

/// How a replica stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Its log is synced and marked as stopped cleanly.
    Cleanly,
    /// As a crash would: its log is left as it is.
    AsACrash,
}

const LEADER: Values = Values::gauge(
    "oleaph_shard_leader",
    "1 while this node's replica of the shard leads it, 0 otherwise.",
);
const TERM: Values = Values::gauge(
    "oleaph_raft_term",
    "The Raft term the replica is in; it grows by one an election.",
);
const LAST_LOG: Values = Values::gauge(
    "oleaph_raft_last_log_index",
    "The index of the last entry in the replica's log.",
);
const APPLIED: Values = Values::gauge(
    "oleaph_raft_applied_index",
    "The index of the last entry the replica applied.",
);
const FOOTPRINT: Values = Values::gauge(
    "oleaph_shard_footprint_bytes",
    "The bytes the shard's keys, with every version they keep, and its graph take: about its snapshot's size.",
);
pub(crate) const DOWN: Values = Values::gauge(
    "oleaph_replicas_down",
    "Replicas the node holds that do not run, because its disk failed.",
);
const KEYS: Values = Values::gauge(
    "oleaph_shard_keys",
    "The keys the shard keeps versions of, removed ones included.",
);
pub(crate) const FLUSH: Values = Values::gauge(
    "oleaph_raft_flush_millis",
    "The longest the replica holds appended entries before it syncs them; 0 when it syncs each append.",
);
pub(crate) const COMMITS: Histograms = Histograms::new(
    "oleaph_commit_seconds",
    "How long each proposal this replica made as the leader took to commit and apply.",
);

/// Adds to `out`, labelled `shard`, what every replica tells: `gauges`,
/// whether it leads, its term, the index of the last entry of its log and
/// of the last it applied, and its shard's `size`, its footprint and its
/// keys, if it could tell it.
pub(crate) fn expose_shard(
    out: &mut Exposition,
    shard: &[Label],
    gauges: [u64; 4],
    size: Option<(u64, u64)>,
) {
    let [leads, term, last_log, applied] = gauges;
    out.value(&LEADER, shard, leads);
    out.value(&TERM, shard, term);
    out.value(&LAST_LOG, shard, last_log);
    out.value(&APPLIED, shard, applied);
    // A medium that fails to read leaves the shard's size unknown, and
    // unsaid.
    if let Some((footprint, keys)) = size {
        out.value(&FOOTPRINT, shard, footprint);
        out.value(&KEYS, shard, keys);
    }
}

/// The bytes the shard's keys and graph take and the keys it keeps, walking
/// them.
pub(crate) fn size(state: Reading<'_, AnyMedium>) -> Result<(u64, u64), PagedError> {
    let keys = state
        .kv()
        .keys()
        .try_fold(0_u64, |keys, key| key.map(|_| keys.saturating_add(1)))?;
    Ok((state.footprint()?.bytes(), keys))
}

#[cfg(test)]
mod tests {
    use super::Member;
    use crate::types::NodeId;

    #[test]
    fn a_member_is_reached_once_it_listens() {
        let secret = oleaph_crypto::NodeSecret::from_seed([7; 32]);
        let member = Member::new(NodeId::new(7), secret);
        assert_eq!(member.reached(), None, "it listens nowhere yet");
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 7));
        let listening = member.at(addr);
        assert_eq!(listening.reached(), Some(listening.peer(addr)));
    }
}
