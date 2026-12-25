//! Carrying errands between the shards many namespaces share and the
//! directory that places the namespaces there.
//!
//! The directory opens and erases a namespace by an errand of its shard,
//! which the shard runs on a proof that the directory asks it, and the
//! directory frees the name of an erased one on a proof that the shard
//! erased it. It moves one by an errand to each of two shards: the one that
//! is to hold it takes what the other gave on proofs too, a chunk at a time.
//! Anyone may bring any of these: a client that opens a namespace does
//! not wait for this. The members of each committee bring what no one did,
//! from the other's proofs ([`carry`]).
//!
//! One member brings them at a time, each in its turn by the clock, since
//! what a second one brings only costs the shard a refusal. A member that
//! does not when it should leaves it to the next.

use std::fmt;
use std::time::{Duration, SystemTime};

use oleaph_bft::{Awaited, Entries, Errand, Grounds, Residence, Strain, Tenant, Time};
use oleaph_charter::Keeps;
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Replicated as _};
use oleaph_meta::tenants::{Ask, Tenants, Unlistable};
use oleaph_net::{BftReplica, Quic, Store, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Span, Window};

use super::endorse::prove;
use crate::charter::Committees;
use crate::charter::directory::taken;
use crate::client;

/// How often a node looks for errands to bring, and how long a member's
/// turn is.
pub const EVERY: Duration = Duration::from_secs(10);

/// The most steps of errands, chunks of a namespace, or proofs for the
/// directory that a member brings in one round: the node's other chores wait for it.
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
    /// What the shard keeps of its errands and namespaces does not read.
    #[error("what the shard keeps of its namespaces does not read: {0}")]
    Unread(String),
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
/// The next errands of a shard many namespaces share, from their directory,
/// and what is on its way there, from the shards that gave it; to a
/// directory, what it waits for of its namespaces, from their shards, and
/// that one of those is busy and another is not.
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
        Keeps::Shared(rules) => {
            let ran = bringing.errands(rules.directory()).await?;
            Ok(ran.saturating_add(bringing.landings().await?))
        }
        Keeps::Directory(_) => {
            let learnt = bringing.learnt().await?;
            Ok(learnt.saturating_add(bringing.relief().await?))
        }
        Keeps::Data | Keeps::Registry | _ => Ok(0),
    }
}

/// Why what a shard keeps does not read, as `undone` says.
fn unread(undone: impl fmt::Debug) -> Unbrought {
    Unbrought::Unread(format!("{undone:?}"))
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

/// The window of `key` alone, of `shard`.
fn alone(key: &[u8], shard: ShardId) -> Result<Window, Unbrought> {
    let span = Span::new(key, End::Before([key, &[0]].concat()));
    span.map(Window::from).ok_or(Unbrought::Unproved(shard))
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
            let place = ran.map_err(unread)?;
            let Some(grounds) = self.grounds(directory, &Errand::key(here, place)).await? else {
                return Ok(brought);
            };
            self.bring(Vec::new(), &grounds).await?;
        }
        Ok(MOST)
    }

    /// Brings the shard the namespaces on their way to it, as far as the
    /// shards that gave them prove what they held. One that is not given yet
    /// is left for later.
    async fn landings(&self) -> Result<usize, Unbrought> {
        let read = self.replica.read(|state| Awaited::all(state.kv())).await?;
        let mut waiting = read.map_err(unread)?.into_iter();
        let mut next = waiting.next();
        let mut brought: usize = 0;
        for _ in 0..MOST {
            let Some(tenant) = next else {
                break;
            };
            match self.land(tenant).await? {
                Some(()) => brought = brought.saturating_add(1),
                None => next = waiting.next(),
            }
        }
        Ok(brought)
    }

    /// Brings the shard the next chunk of `tenant`, if it takes one.
    async fn land(&self, tenant: Tenant) -> Result<Option<()>, Unbrought> {
        let read = self
            .replica
            .read(move |state| Residence::of(state.kv(), tenant));
        let Some(Residence::Awaited(awaited)) = read.await?.map_err(unread)? else {
            return Ok(None);
        };
        let giver = awaited.by().other();
        let Some(window) = awaited.chunk(tenant) else {
            return Ok(None);
        };
        let (grounds, _entries) = self.proven(giver, window, Deadline::ZERO).await?;
        Ok(self.bring(tenant.landing(), &grounds).await.ok())
    }

    /// Brings the directory the proofs of what it waits for of its
    /// namespaces. What did not come to pass yet is left for later.
    async fn learnt(&self) -> Result<usize, Unbrought> {
        let read = self
            .replica
            .read(|state| Tenants::pending(state.kv(), MOST));
        let mut brought: usize = 0;
        for (tenant, listed) in read.await?? {
            let Some((shard, key)) = listed.awaits(tenant) else {
                continue;
            };
            let Ok(Some(grounds)) = self.grounds(shard, &key).await else {
                continue;
            };
            let ask = Ask::Learn(tenant).to_bytes()?;
            if self.bring(ask, &grounds).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// Has the directory move a namespace from the busiest of its shards to
    /// the idlest, if that relieves it, on proofs of how busy each is: how
    /// many it moves. The directory refuses while an earlier one settles.
    ///
    /// A shard no one writes to rests, and what it said last may be old. So
    /// this looks first, and has only the two that it is about say anew.
    async fn relief(&self) -> Result<usize, Unbrought> {
        let now = Time::of(SystemTime::now());
        let read = self.replica.read(|state| Tenants::sharers(state.kv()));
        let mut strains = Vec::new();
        for shard in read.await??.into_iter().take(MOST) {
            let window = alone(Strain::KEY, shard)?;
            let Ok((_, held)) = self.proven(shard, window, Deadline::ZERO).await else {
                continue;
            };
            let held = held.first().map(|(_, value)| value.as_slice());
            if let Some((_, strain, allowed)) = Strain::read(held, now) {
                strains.push((shard, strain, allowed));
            }
        }
        let Some((from, to)) = Tenants::relief(&strains) else {
            return Ok(0);
        };
        let said = |shard| async move {
            let window = alone(Strain::KEY, shard)?;
            let said = self.proven(shard, window, Strain::since(now)).await;
            said.map(|(grounds, _)| grounds)
        };
        let Some(grounds) = said(from).await?.and(said(to).await?) else {
            return Ok(0);
        };
        let ask = Ask::Relieve(from, to).to_bytes()?;
        Ok(usize::from(self.bring(ask, &grounds).await.is_ok()))
    }

    /// What proves the value `shard` holds under `key`; `None` when it is
    /// proved to hold none.
    async fn grounds(&self, shard: ShardId, key: &[u8]) -> Result<Option<Grounds>, Unbrought> {
        let (grounds, entries) = self
            .proven(shard, alone(key, shard)?, Deadline::ZERO)
            .await?;
        Ok((!entries.is_empty()).then_some(grounds))
    }

    /// What proves what `shard` held of `window` at `since` or later, and
    /// that.
    async fn proven(
        &self,
        shard: ShardId,
        window: Window,
        since: Deadline,
    ) -> Result<(Grounds, Entries), Unbrought> {
        let from = (self.replica, shard);
        let proven = prove(self.committees, &self.client, from, (&[window], since)).await;
        let proven = proven.and_then(|(proofs, entries)| Some((proofs.into_grounds()?, entries)));
        proven.ok_or(Unbrought::Unproved(shard))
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
