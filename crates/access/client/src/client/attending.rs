//! What a client asks of a committee that may hand its shard on, and reads
//! whose answers are to be kept up to date.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Abort, Outcome, Version};
use parking_lot::Mutex;

use super::agree::{self, Asks};
use super::anchor::Anchor;
use super::tenant::{Home, Lodges, Lodging, Sight};
use crate::remote::{Call, Findings, Live, Reply, Request, Sight as Seen, Told, What};
use crate::shards::Shards;
use crate::shards::limits::{CALL_TIMEOUT, whole};
use crate::shards::time::Time;
use crate::shards::voices::{Attended, Trusting, Voice};

/// What knows which committees keep which shards.
pub(super) trait Seats: Asks + Lodges + Sync {
    /// What it tells the time by.
    type Clock: Time;

    fn clock(&self) -> &Self::Clock;

    /// The replica in the same process, if any.
    fn neighbour(&self) -> Option<NodeId>;

    /// Where the committee of `shard` stands now.
    fn stand(&self, shard: ShardId) -> impl Future<Output = Option<Anchor>> + Send;

    /// The committee that `shard` was handed to by `committee`, if any.
    fn next(
        &self,
        shard: ShardId,
        committee: &BTreeSet<NodeId>,
    ) -> impl Future<Output = Option<BTreeSet<NodeId>>> + Send;

    /// Goes by `reply` of `shard` from now on.
    fn learns(&self, shard: ShardId, reply: &Reply) -> impl Future<Output = ()> + Send;

    /// The version that `shard` is known to have reached, a shard of a committee:
    /// what a member tells may be older.
    fn floor(&self, shard: ShardId) -> Version;

    /// Notes that `shard` reached `at`: what is read of it from now on is of
    /// that at least.
    fn raise(&self, shard: ShardId, at: Version);

    /// The shard `own` as a space is routed by it that shares its shard, and
    /// where that is; `None` when it is no such shard.
    fn lodged(&self, own: ShardId) -> Option<(Shard, Home, Sight)>;
}

/// Which chance a read of a committee has: the first, or, once another
/// committee took over, the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chance {
    First,
    Last,
}

/// What `read` makes of the members that keep `shard`, as `client` knows it, for
/// `call`: those of `committee`, or, if it comes to nothing in time, once more
/// of the committee that took over.
pub(super) async fn each_chance<Came: Send, F>(
    client: &impl Seats,
    committee: BTreeSet<NodeId>,
    (shard, call): (ShardId, &Call),
    read: impl Fn(BTreeSet<NodeId>) -> F,
) -> Option<Came>
where
    F: Future<Output = Option<Came>> + Send,
{
    let mut members = committee;
    let mut chance = Chance::First;
    loop {
        let reading = read(members.clone());
        let came = client.clock().within(whole(call), reading).await.flatten();
        if came.is_some() || chance == Chance::Last {
            return came;
        }
        members = client.next(shard, &members).await?;
        chance = Chance::Last;
    }
}

/// The committee that keeps `shard` now, as far as it tells in time.
pub(super) async fn seated(client: &impl Seats, shard: ShardId) -> Option<BTreeSet<NodeId>> {
    let sitting = client.stand(shard);
    let sitting = client.clock().within(CALL_TIMEOUT, sitting).await;
    Some(sitting.flatten()?.committee())
}

/// What `live` comes to on the Byzantine fault tolerant `shard` by the word of
/// those that `trusting` names: `None` when nobody gives it.
pub(super) async fn attend(
    client: &impl Seats,
    asked: (ShardId, Live),
    trusting: Trusting<'_>,
) -> Option<Attended> {
    match trusting {
        Trusting::Shard(doubted) => agreed(client, asked, doubted).await,
        Trusting::Beside => beside(client, client.neighbour()?, asked).await,
        Trusting::Member(id) => alone(client, id, asked).await,
    }
}

/// What the member `id` says that `live` comes to on `shard`. That may be less
/// than this client saw of the shard.
async fn alone(
    client: &impl Seats,
    id: NodeId,
    (shard, live): (ShardId, Live),
) -> Option<Attended> {
    let keeps = client.lodged(shard);
    let keeps = keeps.map_or(shard, |(_, home, _)| home.shard());
    // It is to tell of all that was seen before it is asked.
    let floor = client.floor(keeps);
    let asked = Request::Shard(shard, Call::Live(Box::new(live)));
    let reply = client.ask_one(id, asked).await?;
    let Reply::Told(told) = reply else {
        return Some(Attended::Unwatched(reply));
    };
    Some(Attended::By(vec![(Voice::Member(id), told.above(floor))]))
}

/// What `live` comes to on the Byzantine fault tolerant `shard`, which may be
/// one that this client alone routes a space by that shares its shard, by the
/// word of as many members as it takes to believe them, those `doubted` asked
/// last: `None` when nobody keeps it.
async fn agreed(
    client: &impl Seats,
    (shard, live): (ShardId, Live),
    doubted: &BTreeSet<NodeId>,
) -> Option<Attended> {
    let call = Call::Live(Box::new(live));
    let Some((own, home, sight)) = client.lodged(shard) else {
        return attended(client, (shard, call), doubted).await;
    };
    // What each member said, next to what they said alike.
    let said = Mutex::new(Vec::new());
    let ask = |asked| {
        let said = &said;
        async move {
            Some(
                match attended(client, (home.shard(), asked), doubted).await? {
                    Attended::By(told) => {
                        let alike = told.first()?.1.clone().plain();
                        *said.lock() = told;
                        Reply::Told(Box::new(alike))
                    }
                    Attended::Unwatched(reply) => reply,
                },
            )
        }
    };
    let lodging = Lodging::new(client);
    let reply = lodging.call((own, home, sight), call, ask).await?;
    if !matches!(reply, Reply::Told(_)) {
        return Some(Attended::Unwatched(reply));
    }
    let said = said.into_inner().into_iter();
    let told = said.map(|(voice, told)| Some((voice, home.retell(told)?)));
    Some(Attended::By(told.collect::<Option<_>>()?))
}

/// What `call`, a [`Call::Live`], comes to on the shard `shard` of a committee,
/// of whose members those `doubted` are asked last.
async fn attended(
    client: &impl Seats,
    (shard, call): (ShardId, Call),
    doubted: &BTreeSet<NodeId>,
) -> Option<Attended> {
    let asked = &call;
    let read = |members: BTreeSet<NodeId>| async move {
        let floor = client.floor(shard);
        let (with, of) = ((client, client.clock()), (&members, doubted));
        agree::attend(with, of, asked.clone(), (shard, floor)).await
    };
    let committee = seated(client, shard).await?;
    let attended = each_chance(client, committee, (shard, asked), read).await?;
    match &attended {
        Attended::Unwatched(reply) => client.learns(shard, reply).await,
        // One of them is honest: what it watches changed no later than that.
        Attended::By(told) => {
            if let Some(at) = told.first().and_then(|(_, told)| minded(told)) {
                client.raise(shard, at);
            }
        }
    }
    Some(attended)
}

/// The version from which on `told` tells of the changes of what somebody
/// minds.
fn minded(told: &Told) -> Option<Version> {
    let What::Kept(kept) = told.what() else {
        return None;
    };
    let Findings::Sights(sights) = &kept.findings else {
        return None;
    };
    let versions = sights.iter().filter_map(|sight| {
        let Seen::Minded(at) = sight else {
            return None;
        };
        Some(*at)
    });
    versions.max()
}

/// What the replica `id` alone says that `live` comes to on `shard`, if it
/// finds anything: what bars the call there, the shard has to say.
async fn beside(
    client: &impl Shards,
    id: NodeId,
    (shard, live): (ShardId, Live),
) -> Option<Attended> {
    let call = Call::Live(Box::new(live));
    let reply = client.ask_one(id, Request::Shard(shard, call)).await?;
    let Reply::Told(told) = &reply else {
        return None;
    };
    let is_barred = matches!(
        told.what(),
        What::Kept(kept) if matches!(
            &kept.findings,
            Findings::Outcome(Outcome::Aborted(Abort::Barred(_)))
        )
    );
    (!is_barred).then(|| Attended::of(Voice::Member(id), reply))
}
