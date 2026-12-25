//! Carrying errands between the shards many namespaces share and the
//! directory that places the namespaces there.
//!
//! The directory opens and erases a namespace by an errand of its shard,
//! which the shard runs on a proof that the directory asks it, and the
//! directory frees the name of an erased one on a proof that the shard
//! erased it. Anyone may bring either: a client that opens a namespace does
//! not wait for this. The members of each committee bring what no one did,
//! from the other's proofs ([`carry`]).
//!
//! One member brings them at a time, each in its turn by the clock, since
//! what a second one brings only costs the shard a refusal. A member that
//! does not when it should leaves it to the next.

use std::time::{Duration, SystemTime};

use oleaph_bft::{Errand, Grounds};
use oleaph_charter::Keeps;
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Replicated as _};
use oleaph_meta::tenants::{Ask, Tenants, Unlistable};
use oleaph_net::{BftReplica, Quic, Store, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Span};

use super::endorse::prove;
use crate::charter::Committees;
use crate::charter::directory::taken;
use crate::client;

/// How often a node looks for errands to bring, and how long a member's
/// turn is.
pub const EVERY: Duration = Duration::from_secs(10);

/// The most steps of errands, or names to free, that a member brings in one
/// round: the node's other chores wait for it.
const MOST: usize = 64;

/// Why a member did not bring what it should.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unbrought {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// No member reached proves what the other shard holds, or the shard's
    /// terms believe no committee of it.
    #[error("no member of {0} proves what it holds")]
    Unproved(ShardId),
    /// The count of the errands a shard ran does not read.
    #[error("the count of errands does not read: {0}")]
    Uncounted(String),
    /// What the directory holds does not read.
    #[error(transparent)]
    Unlistable(#[from] Unlistable),
    /// An ask does not encode.
    #[error(transparent)]
    Unwritten(#[from] std::io::Error),
    /// The shard did not take it, as it settled.
    #[error("{shard} did not take it: {settled}")]
    Unsettled {
        /// The shard.
        shard: ShardId,
        /// How it settled.
        settled: String,
    },
    /// The shard could not be asked.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has this node's replica of `shard`, which `keeps` what its charter says,
/// bring the shard what others prove for it, if it is this member's turn:
/// how many it brought.
///
/// The next errands of a shard many namespaces share, from their directory;
/// to a directory, what shows that a namespace is erased, from its shard.
/// To any other shard, nothing.
///
/// # Errors
///
/// [`Unbrought`]; what it brought before stays.
pub async fn carry(
    (store, quic): (&Store, &Quic),
    committees: &Committees,
    (shard, keeps): (ShardId, &Keeps),
) -> Result<usize, Unbrought> {
    let replica = committees.get(&shard).ok_or(Unbrought::NoReplica(shard))?;
    let now = Deadline::of(SystemTime::now());
    let vouchers = replica.vouchers();
    if !on_turn(vouchers.committee().members(), replica.node(), now) {
        return Ok(0);
    }
    let bringing = Bringing {
        client: client(store, quic),
        committees,
        replica,
    };
    match keeps {
        Keeps::Shared(rules) => bringing.errands(rules.directory()).await,
        Keeps::Directory(_) => bringing.burials().await,
        Keeps::Data | Keeps::Registry | _ => Ok(0),
    }
}

/// Whether it is the turn of `node` among `members`, which take turns of
/// [`EVERY`], at `now`.
fn on_turn(members: impl IntoIterator<Item = NodeId>, node: NodeId, now: Deadline) -> bool {
    let members: Vec<_> = members.into_iter().collect();
    let turn = now
        .millis()
        .checked_div(EVERY.as_millis().try_into().unwrap_or(u64::MAX));
    let count = u64::try_from(members.len()).unwrap_or(u64::MAX);
    turn.and_then(|turn| turn.checked_rem(count))
        .and_then(|turn| members.get(usize::try_from(turn).ok()?))
        .is_some_and(|on| *on == node)
}

/// A member that brings its shard what others prove.
struct Bringing<'node> {
    client: Client<Quic, Wall>,
    committees: &'node Committees,
    replica: &'node BftReplica,
}

impl Bringing<'_> {
    /// Brings the shard its next errands, as `directory` asks them, until
    /// there is none.
    async fn errands(&self, directory: ShardId) -> Result<usize, Unbrought> {
        let here = self.replica.shard().id();
        for brought in 0..MOST {
            let ran = self.replica.read(|state| Errand::ran(state.kv())).await?;
            let place = ran.map_err(|undone| Unbrought::Uncounted(format!("{undone:?}")))?;
            let Some(grounds) = self.grounds(directory, &Errand::key(here, place)).await? else {
                return Ok(brought);
            };
            self.bring(Vec::new(), &grounds).await?;
        }
        Ok(MOST)
    }

    /// Brings the directory the proofs that the namespaces it erases are
    /// gone. One whose shard did not erase it yet is left for later.
    async fn burials(&self) -> Result<usize, Unbrought> {
        let read = self
            .replica
            .read(|state| Tenants::erasing(state.kv(), MOST));
        let mut brought: usize = 0;
        for (tenant, listed) in read.await?? {
            let Ok(Some(grounds)) = self.grounds(listed.shard(), Errand::COUNT).await else {
                continue;
            };
            let ask = Ask::Bury(tenant).to_bytes()?;
            if self.bring(ask, &grounds).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// What proves the value `shard` holds under `key`; `None` when it is
    /// proved to hold none.
    async fn grounds(&self, shard: ShardId, key: &[u8]) -> Result<Option<Grounds>, Unbrought> {
        let alone = Span::new(key, End::Before([key, &[0]].concat()));
        let from = (self.replica, shard);
        let proven = prove(self.committees, &self.client, from, alone.as_slice()).await;
        let (proofs, entries) = proven.ok_or(Unbrought::Unproved(shard))?;
        if entries.is_empty() {
            return Ok(None);
        }
        let grounds = proofs.into_grounds().ok_or(Unbrought::Unproved(shard))?;
        Ok(Some(grounds))
    }

    /// Has the shard take `command` on `grounds`.
    async fn bring(&self, command: Vec<u8>, grounds: &Grounds) -> Result<(), Unbrought> {
        let settled = self.replica.issue_grounded(command, grounds).await?;
        taken(&settled).map_err(|settled| Unbrought::Unsettled {
            shard: self.replica.shard().id(),
            settled,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_storage::Deadline;

    use super::on_turn;

    #[test]
    fn members_take_turns_one_at_a_time() {
        let members = [3, 5, 8].map(NodeId::new);
        let on = |millis| {
            let now = Deadline::from_millis(millis);
            let on = members.iter().filter(|node| on_turn(members, **node, now));
            on.map(|node| node.get()).collect::<Vec<_>>()
        };
        for (millis, node) in [(0, 3), (9_999, 3), (10_000, 5), (20_000, 8), (30_000, 3)] {
            assert_eq!(on(millis), [node], "{millis}");
        }
        assert!(
            !on_turn(members, NodeId::new(4), Deadline::ZERO),
            "no member"
        );
        assert!(!on_turn([], NodeId::new(3), Deadline::ZERO), "no one");
    }
}
