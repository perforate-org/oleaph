//! Carrying errands between the shards many spaces share and the
//! directory that places the spaces there.
//!
//! The directory opens and erases a space by an errand of its shard,
//! which the shard runs on a proof that the directory asks it, and the
//! directory frees the name of an erased one on a proof that the shard
//! erased it. It moves one by an errand to each of two shards: the one that
//! is to hold it takes what the other holds on proofs too, a chunk at a time,
//! which a member of the directory brings all the way ([`Movers`]).
//! It has one erased, too, on a proof that its shard was not paid for it for
//! too long, which the shard finds when it is told to look ([`Overdue`]).
//! It tells whoever asks where each shard stands, which the successions of the
//! shard's committees carry on. It has the committee of a shard found another
//! ([`found`](super::found)), and tells of that on their consent, and places
//! spaces there on a proof that it runs. It removes one again that a single space
//! had, once that is gone from there. Where its operators say that another shard
//! goes on in place of one that is gone, it does so on a proof that the other
//! runs, and leads the spaces on there ([`Movers`]). Anyone may bring any of these: a
//! client that opens a space does not wait for this. The members of each
//! committee bring what no one did, from the other's proofs ([`carry`]).
//!
//! One member brings them at a time, each in its turn by the clock, since
//! what a second one brings only costs the shard a refusal. A member that
//! does not when it should leaves it to the next.

mod moving;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, SystemTime};

use oleaph_bft::{
    Burden, Consented, Entries, Errand, Grounds, Overdue, Reshaping, Residence, Roll, Shared,
    Tenant, Time,
};
use oleaph_charter::Keeps;
use oleaph_client::Client;
use oleaph_consensus::{NodeId, Replicated as _};
use oleaph_meta::tenants::founding::{self, Stage, Wanted};
use oleaph_meta::tenants::{
    Ask, Phase, Taking, Tenants, Unlistable, emptying, heirs, removing, standings,
};
use oleaph_net::{BftReplica, Quic, Wall};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Span, Window};

pub use self::moving::{EVERY as MOVES_EVERY, Movers};
use super::endorse::prove;
use super::record::{reshaped, went_on};
use crate::charter::Committees;
use crate::charter::directory::taken;
use crate::{Net, client};

/// How often a node looks for errands to bring, and how long a member's
/// turn is.
pub const EVERY: Duration = Duration::from_secs(10);

/// The least a shard's clock shows once it made a height: one that made none
/// yet, for nobody writes to it, makes one to prove what it held by then.
const STARTED: Deadline = Deadline::from_nanos(1);

/// The most steps of errands, chunks of a space, or proofs for the
/// directory that a member brings in one round: the node's other chores wait for it.
const MOST: usize = 64;

/// At how many spaces of a shard a member looks in one round, for whether
/// they are paid for.
const LOOKS: u32 = 64;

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
    /// What the shard keeps of its errands and spaces does not read.
    #[error("what the shard keeps of its spaces does not read: {0}")]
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
/// The next errands of a shard many spaces share, from their directory, and
/// that some there are not paid for; to a directory, what it waits for of its spaces, from
/// their shards, that some ended there, that one of those became busy or full,
/// and that one is busy, or about to be full, and another is not. What the
/// directory moves, [`Movers`] bring there. To any other shard, nothing.
/// It reaches the others through `net`.
///
/// # Errors
///
/// [`Unbrought`]; what it brought before stays.
pub async fn carry(
    net: Net<'_>,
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
        client: client(net),
        committees,
        replica,
    };
    match keeps {
        Keeps::Shared(rules) => {
            let ran = bringing.errands(rules.directory()).await?;
            let owe = bringing.overdue(*rules, now).await?;
            Ok(ran.saturating_add(owe))
        }
        Keeps::Directory(_) => bringing.placing(now).await,
        Keeps::Data | Keeps::Registry | _ => Ok(0),
    }
}

/// Why what a shard keeps does not read, as `undone` says.
fn unread(undone: impl fmt::Debug) -> Unbrought {
    Unbrought::Unread(format!("{undone:?}"))
}

/// Which turn it is at `now`, of members that take turns of [`EVERY`].
fn turn(now: Deadline) -> Option<u64> {
    let every = EVERY.as_millis().try_into().unwrap_or(u64::MAX);
    now.millis().checked_div(every)
}

/// Whether it is the turn of `node` among `members`, which take turns of
/// [`EVERY`], at `now`.
pub(in crate::chores) fn on_turn(
    members: impl IntoIterator<Item = NodeId>,
    node: NodeId,
    now: Deadline,
) -> bool {
    let members: Vec<_> = members.into_iter().collect();
    let count = u64::try_from(members.len()).unwrap_or(u64::MAX);
    turn(now)
        .and_then(|turn| turn.checked_rem(count))
        .and_then(|turn| members.get(usize::try_from(turn).ok()?))
        .is_some_and(|on| *on == node)
}

/// The window of `key` alone, of `shard`.
fn alone(key: &[u8], shard: ShardId) -> Result<Window, Unbrought> {
    let span = Span::new(key, End::Before([key, &[0]].concat()));
    span.map(Window::from).ok_or(Unbrought::Unproved(shard))
}

/// What a shard of a directory says of the spaces it holds.
struct Seen {
    shard: ShardId,
    /// Whose spaces it takes. Those of one that does not take any are not moved to
    /// relieve it.
    taking: Taking,
    /// What it carries, as of late.
    burden: Option<Burden>,
    /// Those that ended there.
    ended: BTreeSet<Tenant>,
}

/// What each of the shards of `seen` carries that takes `taking`, of those that
/// say so.
fn burdens(seen: &[Seen], taking: Taking) -> Vec<(ShardId, Burden)> {
    let burdens = seen
        .iter()
        .filter(|seen| seen.taking == taking)
        .filter_map(|seen| Some((seen.shard, seen.burden?)));
    burdens.collect()
}

/// A member that brings its shard what others prove.
struct Bringing<'node> {
    client: Client<Quic, Wall>,
    committees: &'node Committees,
    replica: &'node BftReplica,
}

impl Bringing<'_> {
    /// Brings the directory all that it goes by, in its turn at `now`.
    async fn placing(&self, now: Deadline) -> Result<usize, Unbrought> {
        let replaced = self.replaced().await?;
        let succeeded = self.succeeded().await?;
        let founded = self.founded().await?;
        let learnt = self.learnt().await?;
        let seen = self.seen().await?;
        let lapsed = self.lapsed(&seen).await?;
        let weighed = self.weighed(&seen).await?;
        let relieved = self.relief(&seen).await?;
        let unloaded = self.unloading(&seen, now).await?;
        let emptied = self.emptied(&seen, now).await?;
        let removed = self.removed().await?;
        let brought = [
            replaced, succeeded, founded, learnt, lapsed, weighed, relieved, unloaded, emptied,
            removed,
        ];
        Ok(brought.into_iter().fold(0, usize::saturating_add))
    }

    /// Has the directory have the shards that its operators named go on in place
    /// of others, once those run: how many.
    async fn replaced(&self) -> Result<usize, Unbrought> {
        let named: Vec<_> = self.replica.terms().heirs().collect();
        if named.is_empty() {
            return Ok(0);
        }
        let read = self.replica.read(|state| Tenants::sharers(state.kv()));
        let sharers: BTreeSet<_> = read.await??.into_iter().map(|(shard, _)| shard).collect();
        let mut brought: usize = 0;
        for (shard, heir) in named
            .into_iter()
            .filter(|(shard, _)| sharers.contains(shard))
        {
            let runs = [alone(Errand::COUNT, heir.shard())?];
            let Ok((grounds, _)) = self.proven(heir.shard(), &runs, STARTED).await else {
                continue;
            };
            let ask = Ask::Replace(shard).to_bytes()?;
            // Another may have asked it.
            if self.bring(ask, &grounds).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// Tells the directory of the committees its shards went on to since those
    /// it tells of: how many.
    async fn succeeded(&self) -> Result<usize, Unbrought> {
        let read = self.replica.read(|state| standings::all(state.kv()));
        let mut next = Vec::new();
        for (shard, standing) in read.await?? {
            let at = (standing.vouchers(), standing.peers());
            let went = went_on(self.committees, &self.client, shard, at).await;
            next.extend(went.into_iter().map(|succession| (shard, succession)));
        }
        let mut brought: usize = 0;
        for (shard, succession) in next {
            let ask = Ask::Succeed(shard, Box::new(succession)).to_bytes()?;
            // Another may have told it.
            if self.bring(ask, &Grounds::default()).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// Tells the directory of the shards it asked for that their committees
    /// consented to since, or that run by now: how many.
    async fn founded(&self) -> Result<usize, Unbrought> {
        let read = self.replica.read(|state| founding::all(state.kv()));
        let mut brought: usize = 0;
        for (beside, wanted) in read.await?? {
            // Another may have told it.
            let told = self.tell_of(beside, wanted).await;
            brought = brought.saturating_add(told.unwrap_or(0));
        }
        Ok(brought)
    }

    /// Tells the directory how far the shard is that it `wanted` beside
    /// `beside`, if it came further: how much it told.
    async fn tell_of(&self, beside: ShardId, wanted: Wanted) -> Result<usize, Unbrought> {
        let (ask, grounds) = if wanted.stage() == Stage::Wanted {
            let read = self
                .replica
                .read(move |state| standings::of(state.kv(), beside));
            let Some(standing) = read.await?? else {
                return Ok(0);
            };
            let at = (beside, &standing);
            let reshaped = reshaped(self.committees, &self.client, at).await;
            let answers = |(reshaping, _): &(Reshaping, _)| matches!(reshaping, Reshaping::Found(founding) if founding.round() == wanted.round());
            let Some((found, signatures)) = reshaped.into_iter().find(answers) else {
                return Ok(0);
            };
            let consented = Consented::new(found, signatures);
            let ask = Ask::Bear(beside, Box::new(consented));
            (ask, Grounds::default())
        } else {
            let runs = [alone(Errand::COUNT, wanted.shard())?];
            let proven = self.proven(wanted.shard(), &runs, STARTED);
            let (grounds, _entries) = proven.await?;
            (Ask::Start(beside), grounds)
        };
        self.bring(ask.to_bytes()?, &grounds).await?;
        Ok(1)
    }

    /// Has the directory remove the shards it had founded for one space each
    /// that is not there any more: how many.
    async fn removed(&self) -> Result<usize, Unbrought> {
        let read = self.replica.read(|state| removing::idle(state.kv()));
        let mut brought: usize = 0;
        for shard in read.await?? {
            let ask = Ask::Remove(shard).to_bytes()?;
            // Another may have asked it.
            if self.bring(ask, &Grounds::default()).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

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

    /// Brings the directory the proofs of what it waits for of its
    /// spaces. What did not come to pass yet is left for later, and so is one
    /// that is to be led on first.
    async fn learnt(&self) -> Result<usize, Unbrought> {
        let read = self.replica.read(|state| {
            let behind = heirs::behind(state.kv(), usize::MAX)?;
            let mut pending = Tenants::pending(state.kv(), MOST)?;
            pending.retain(|(tenant, _)| !behind.contains_key(tenant));
            Ok::<_, Unlistable>(pending)
        });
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

    /// Has the shard, whose rules are `rules`, see to those of its spaces
    /// that hold what nobody pays for: how many it does anything about at
    /// `now`. It looks at some each turn.
    async fn overdue(&self, rules: Shared, now: Deadline) -> Result<usize, Unbrought> {
        let slice = (turn(now).unwrap_or(0), LOOKS);
        let read = self
            .replica
            .read(move |state| rules.overdue(state.kv(), now, slice));
        let mut brought: usize = 0;
        for tenant in read.await?.map_err(unread)? {
            let said = Overdue::new(tenant).to_bytes();
            // Its clock may not be there yet: then it is for a later turn.
            if self.bring(said, &Grounds::default()).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// What the shards of the directory say of what they hold, as far as they
    /// prove it: what they said last, which may be old for one that rests, as
    /// no one writes to it.
    async fn seen(&self) -> Result<Vec<Seen>, Unbrought> {
        let now = Time::of(SystemTime::now());
        let read = self.replica.read(|state| Tenants::sharers(state.kv()));
        let mut seen = Vec::new();
        for (shard, taking) in read.await??.into_iter().take(MOST) {
            let windows = [alone(Burden::KEY, shard)?, alone(Roll::ENDED.key(), shard)?];
            let Ok((_, held)) = self.proven(shard, &windows, Deadline::ZERO).await else {
                continue;
            };
            let value = |key: &[u8]| {
                let entry = held.iter().find(|(held, _)| held == key);
                entry.map(|(_, value)| value.as_slice())
            };
            seen.push(Seen {
                shard,
                taking,
                burden: Burden::read(value(Burden::KEY), now),
                ended: Roll::read(value(Roll::ENDED.key())).unwrap_or_default(),
            });
        }
        Ok(seen)
    }

    /// Has the directory erase the spaces that ended where they are, as
    /// `seen` tells: how many.
    async fn lapsed(&self, seen: &[Seen]) -> Result<usize, Unbrought> {
        let ended = seen
            .iter()
            .flat_map(|seen| seen.ended.iter().map(|tenant| (*tenant, seen.shard)));
        let mut brought: usize = 0;
        for (tenant, shard) in ended.take(MOST) {
            let read = self
                .replica
                .read(move |state| Tenants::listed(state.kv(), tenant));
            // One that is being erased is listed there until it is.
            let stays = read
                .await??
                .is_some_and(|listed| listed.phase() == Phase::Open);
            if !stays {
                continue;
            }
            let Ok(Some(grounds)) = self.grounds(shard, &tenant.record()).await else {
                continue;
            };
            let ask = Ask::Lapse(tenant).to_bytes()?;
            if self.bring(ask, &grounds).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// Has the directory take note of the shards that became busy or full, or
    /// are so no more, as `seen` tells: how many. Each of those is to say so
    /// anew: what it said last may be of long ago.
    async fn weighed(&self, seen: &[Seen]) -> Result<usize, Unbrought> {
        let now = Time::of(SystemTime::now());
        let mut brought: usize = 0;
        for (shard, burden) in burdens(seen, Taking::Any) {
            let read = self
                .replica
                .read(move |state| Tenants::is_news(state.kv(), shard, burden));
            if !read.await?? {
                continue;
            }
            let Ok(grounds) = self.said(shard, now).await else {
                continue;
            };
            let ask = Ask::Weigh(shard).to_bytes()?;
            if self.bring(ask, &grounds).await.is_ok() {
                brought = brought.saturating_add(1);
            }
        }
        Ok(brought)
    }

    /// What proves what `shard` carries in the minute of `now`.
    async fn said(&self, shard: ShardId, now: Time) -> Result<Grounds, Unbrought> {
        let window = alone(Burden::KEY, shard)?;
        let said = self.proven(shard, &[window], Burden::since(now)).await;
        said.map(|(grounds, _)| grounds)
    }

    /// Has the directory move a space from the busiest of its shards to
    /// the idlest, if that relieves it, on proofs of how busy each is: how
    /// many it moves. The directory refuses while an earlier one settles.
    ///
    /// This goes by what was `seen` first, and has only the two shards that it
    /// is about say anew.
    async fn relief(&self, seen: &[Seen]) -> Result<usize, Unbrought> {
        let now = Time::of(SystemTime::now());
        let Some((from, to)) = Tenants::relief(&burdens(seen, Taking::Any)) else {
            return Ok(0);
        };
        let said = |shard| self.said(shard, now);
        let Some(grounds) = said(from).await?.and(said(to).await?) else {
            return Ok(0);
        };
        let ask = Ask::Relieve(from, to).to_bytes()?;
        Ok(usize::from(self.bring(ask, &grounds).await.is_ok()))
    }

    /// Has the directory move a space from the fullest of its shards, if
    /// that is about to be full, to the one that holds the least, on proofs of
    /// what both carry and of what that one holds: how many it moves. It looks
    /// for the one to move among some of them each turn.
    ///
    /// As [`Bringing::relief`], this goes by what was `seen` first.
    async fn unloading(&self, seen: &[Seen], now: Deadline) -> Result<usize, Unbrought> {
        let Some(((from, laden), (to, roomy))) = Tenants::unloading(&burdens(seen, Taking::Any))
        else {
            return Ok(0);
        };
        let slice = (turn(now).unwrap_or(0), MOST);
        let read = self
            .replica
            .read(move |state| Tenants::staying(state.kv(), from, slice));
        let held = self.holding(from, read.await??).await?;
        let Some(tenant) = Tenants::lightest((laden, roomy), &held) else {
            return Ok(0);
        };
        let left = self.unload(from, (tenant, to)).await;
        Ok(usize::from(left.is_ok()))
    }

    /// Has the directory move spaces from the shards that are to be empty to
    /// those with ample room, on proofs as [`Bringing::unloading`]: how many it
    /// moves. It looks at some of them each turn.
    async fn emptied(&self, seen: &[Seen], now: Deadline) -> Result<usize, Unbrought> {
        let roomy = burdens(seen, Taking::Any);
        let mut brought: usize = 0;
        for (from, giver) in burdens(seen, Taking::Nothing) {
            let slice = (turn(now).unwrap_or(0), MOST);
            let read = self
                .replica
                .read(move |state| Tenants::staying(state.kv(), from, slice));
            let held = self.holding(from, read.await??).await?;
            for (tenant, to) in emptying::spread(&held, giver, &roomy) {
                // It may be on its way there already.
                let left = self.unload(from, (tenant, to)).await;
                brought = brought.saturating_add(usize::from(left.is_ok()));
            }
        }
        Ok(brought)
    }

    /// Has the directory move `tenant` from `from` to `to`, on what both prove
    /// to carry now.
    async fn unload(
        &self,
        from: ShardId,
        (tenant, to): (Tenant, ShardId),
    ) -> Result<(), Unbrought> {
        let now = Time::of(SystemTime::now());
        let own = self.holds((from, tenant), now).await?;
        let room = self.said(to, now).await?;
        let grounds = own.and(room).ok_or(Unbrought::Unproved(to))?;
        let ask = Ask::Unload(tenant, to).to_bytes()?;
        self.bring(ask, &grounds).await
    }

    /// Those of `staying` that `shard` proves to hold, with the bytes each does.
    async fn holding(
        &self,
        shard: ShardId,
        staying: Vec<Tenant>,
    ) -> Result<Vec<(Tenant, u64)>, Unbrought> {
        let records = staying.iter().map(|tenant| alone(&tenant.record(), shard));
        let records: Vec<_> = records.collect::<Result<_, _>>()?;
        let (_, entries) = self.proven(shard, &records, Deadline::ZERO).await?;
        let held: BTreeMap<_, _> = entries.into_iter().collect();
        let holding = |tenant: Tenant| {
            let record = held.get(&tenant.record())?;
            Some((tenant, Residence::holding(record)?.bytes()))
        };
        Ok(staying.into_iter().filter_map(holding).collect())
    }

    /// What proves what `tenant` holds on `shard`, and what that carries in the
    /// minute of `now`.
    async fn holds(
        &self,
        (shard, tenant): (ShardId, Tenant),
        now: Time,
    ) -> Result<Grounds, Unbrought> {
        let windows = [alone(Burden::KEY, shard)?, alone(&tenant.record(), shard)?];
        let holds = self.proven(shard, &windows, Burden::since(now)).await;
        holds.map(|(grounds, _)| grounds)
    }

    /// What proves the value `shard` holds under `key`; `None` when it is
    /// proved to hold none.
    async fn grounds(&self, shard: ShardId, key: &[u8]) -> Result<Option<Grounds>, Unbrought> {
        let (grounds, entries) = self
            .proven(shard, &[alone(key, shard)?], Deadline::ZERO)
            .await?;
        Ok((!entries.is_empty()).then_some(grounds))
    }

    /// What proves what `shard` held of `windows` at `since` or later, and
    /// that.
    async fn proven(
        &self,
        shard: ShardId,
        windows: &[Window],
        since: Deadline,
    ) -> Result<(Grounds, Entries), Unbrought> {
        let from = (self.replica, shard);
        let proven = prove(self.committees, &self.client, from, (windows, since)).await;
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
