//! What a client asks of a committee that may hand its shard on, and reads
//! whose answers are to be kept up to date.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Outcome};
use parking_lot::Mutex;

use super::{Client, Reach, Time, agree};
use crate::remote::{Call, Findings, Live, Reply, Request, What};
use crate::shards::Shards as _;
use crate::shards::limits::{CALL_TIMEOUT, whole};
use crate::shards::voices::{Attended, Trusting, Voice};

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
pub(super) async fn each_chance<R: Reach, T: Time, Came: Send, F>(
    client: &Client<R, T>,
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
        let came = client.time.within(whole(call), reading).await.flatten();
        if came.is_some() || chance == Chance::Last {
            return came;
        }
        members = client.succeeded(shard, &members).await?;
        chance = Chance::Last;
    }
}

/// The committee that keeps `shard` now, as far as it tells in time.
pub(super) async fn seated<R: Reach, T: Time>(
    client: &Client<R, T>,
    shard: ShardId,
) -> Option<BTreeSet<NodeId>> {
    let sitting = client.sitting(shard);
    let sitting = client.time.within(CALL_TIMEOUT, sitting).await;
    Some(sitting.flatten()?.committee())
}

/// What `live` comes to on the Byzantine fault tolerant `shard`, which may be
/// one that this client alone routes a space by that shares its shard, by the
/// word of those that `trusting` names: `None` when nobody keeps it.
pub(super) async fn attend<R: Reach, T: Time>(
    client: &Client<R, T>,
    (shard, live): (ShardId, Live),
    trusting: Trusting<'_>,
) -> Option<Attended> {
    let call = Call::Live(Box::new(live));
    let Trusting::Shard(doubted) = trusting else {
        return beside(client, shard, call).await;
    };
    let Some(place) = client.housed(shard) else {
        return attended(client, (shard, call), doubted).await;
    };
    let ((home, sight), own) = (place, client.mapped(shard)?);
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
    let lodging = client.lodging();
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
async fn attended<R: Reach, T: Time>(
    client: &Client<R, T>,
    (shard, call): (ShardId, Call),
    doubted: &BTreeSet<NodeId>,
) -> Option<Attended> {
    let asked = &call;
    let read = |members: BTreeSet<NodeId>| async move {
        let floor = client.provers.lock().floor(shard);
        let (with, of) = ((client, &client.time), (&members, doubted));
        agree::attend(with, of, asked.clone(), (shard, floor)).await
    };
    let committee = seated(client, shard).await?;
    let attended = each_chance(client, committee, (shard, asked), read).await?;
    if let Attended::Unwatched(reply) = &attended {
        client.heard(shard, reply).await;
    }
    Some(attended)
}

/// What the replica beside `client` alone says, if it finds anything: what
/// bars the call there, the shard has to say.
async fn beside<R: Reach, T: Time>(
    client: &Client<R, T>,
    shard: ShardId,
    call: Call,
) -> Option<Attended> {
    let id = client.beside?;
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
