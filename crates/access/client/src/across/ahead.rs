//! Calls of apps across Byzantine fault tolerant shards: run ahead by the
//! members of one of them, and prepared by each shard from what the call
//! read ([`Claim`]).

mod passing;

use std::sync::Arc;

use futures_util::future::join;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, Access, Ahead, Chance, Claim, Command, Deadline, Kept, Metered, Primary, Release, Scout,
    Settling, Spans, Version, Wanted,
};

use self::passing::{locked, pass};
use super::telling::caught_up;
use super::{
    Across, Coordinator, Ending, MOST_RUNS, Outgoing, Placed, Touched, Transacted, Turn, lock_ttl,
};
use crate::remote::{Call, Rehearsal, Rehearse, Rehearsed, Reply};
use crate::shards::results::{Finds, Results};
use crate::shards::untold::Changed;
use crate::shards::{Error, Shards};

/// Runs `call`, of an app of `space`, in a transaction of its own
/// across the shards its keys lie on: what it came to and how the
/// transaction came out, or why the call could not run.
///
/// The vertices it adds go where `settling` says.
///
/// It runs where `place` says, and waits for others as its `turn` says, if it
/// does.
pub(crate) async fn run<S: Shards>(
    coordinator: Coordinator<'_, S>,
    (space, turn): (SpaceId, Option<Turn>),
    (call, settling): (&oleaph_storage::Call, Settling),
    place: Place<'_>,
) -> Result<Result<Came, Abort>, Error> {
    if let Place::Here(kept, results) = place {
        let has_paid = turn.as_ref().is_some_and(|turn| turn.paid_for.is_some());
        let mut txn = coordinator.begin_for((space, call), turn).await;
        // Each shard finds whether the app may do what it did in the graph.
        let kept = kept
            .aside(call.whose(space.get()))
            .reaching(Some(Access::Write))
            // It runs nowhere else, and again with the answers that it awaits
            // it draws the same.
            .drawing_from(chance_for(call)?);
        let kept = if has_paid { kept.tracing() } else { kept };
        let finds = Finds::of(results, (space, call), &kept);
        let mut scout = Scout::new(settling);
        if let Some(finds) = &finds {
            scout = scout.finding(Arc::<Finds>::clone(finds));
        }
        let ran = txn
            .run_on(scout, (space, call), (&kept, finds.as_deref()))
            .await?;
        return Ok(match ran {
            Ok(came) => {
                let logged = txn.take_logged();
                let mut ending = txn.settle().await;
                // A result that is right no more is as a key that was written.
                if let (Ending::Out(Transacted::Committed(_)), Some(finds)) = (&ending, &finds)
                    && !finds.remain().await
                {
                    ending = Ending::Out(Transacted::Aborted);
                }
                // One that did not commit runs again, or says why not.
                if let (Ending::Out(Transacted::Committed(_)), Some(app), Some((shard, entries))) =
                    (&ending, call.app_name(), logged)
                {
                    let on = (space, shard.get());
                    let log = |entry| oleaph_storage::log(on, (call.place(), app), entry);
                    entries.into_iter().for_each(log);
                }
                Ok(Came::Ended(came, ending))
            }
            Err(abort) => match txn.into_wanted() {
                // Nobody holds for it what those were made from.
                Some((wanted, _)) if !wanted.only_reads() && uses(finds.as_deref()) => {
                    Ok(Came::Leans)
                }
                Some((wanted, touched)) => Ok(Came::Awaits(wanted, touched)),
                None => Err(abort),
            },
        });
    }
    let chance = chance_for(call)?;
    let asked = (space, (call, chance), settling);
    let shards = coordinator.shards;
    // What this client changed itself is in its way no longer then.
    caught_up(shards, |_, changed| changed.meets_call(call)).await;
    // Boxed, as is what follows a lock: every call's future would hold room
    // for them.
    let locks = Box::pin(locked(shards, space, call.spans().collect()));
    let (mut ran, mut locks) = join(rehearsed(coordinator, asked), locks).await;
    if let Ok(Ok(ran)) = &ran {
        locks.retain(|(_, key, _)| ran.touches(key));
    }
    if !locks.is_empty() {
        Box::pin(pass(shards, space, locks)).await;
        ran = Box::pin(rehearsed(coordinator, asked)).await;
    }
    let Ran {
        touched,
        now,
        rehearsal,
    } = match ran? {
        Ok(ran) => ran,
        Err(abort) => return Ok(Err(abort)),
    };
    let written = rehearsal.written().to_vec();
    let (release, came, read) = rehearsal.into_parts();
    let ending = claim(
        coordinator,
        touched,
        (space, call.clone()),
        (release, now, chance),
        (read, written),
    )
    .await;
    Ok(Ok(Came::Ended(came, ending)))
}

/// What a call that ran ahead came to.
pub(crate) enum Came {
    /// It ran to its end, and its transaction came out so.
    Ended(Metered, Ending),
    /// It awaits the answers to these requests, and touched this on each shard.
    Awaits(Box<Wanted>, Vec<Placed>),
    /// It awaits the answer to a request that cannot be taken back, and found
    /// results that were kept: it is to run without them.
    Leans,
}

/// Whether a call used any of what `finds` found.
fn uses(finds: Option<&Finds>) -> bool {
    finds.is_some_and(Finds::is_used)
}

/// Where a call across shards runs ahead.
pub(crate) enum Place<'shelf> {
    /// Here, with this version of its app, on what is read of the shards. If it
    /// only reads, it finds the results it asks for among these.
    ///
    /// Byzantine fault tolerant shards take no client's word for what a call of
    /// an app writes, so there this is for one that only reads.
    Here(Box<Kept>, Option<&'shelf Arc<dyn Results>>),
    /// At the members of the shard that holds its first key.
    Home,
}

/// A call that ran ahead.
struct Ran {
    /// The shards it touched.
    touched: Vec<Touched>,
    /// The moment it was told that it is.
    now: Deadline,
    rehearsal: Rehearsal,
}

impl Ran {
    /// Whether it read or wrote `key`.
    fn touches(&self, key: &[u8]) -> bool {
        let written = self.rehearsal.written();
        self.rehearsal.read().has_read(key) || written.iter().any(|written| written == key)
    }
}

/// Runs `call`, of `space`, ahead in a transaction of its own: what it
/// came to, or why it could not run.
async fn rehearsed<S: Shards>(
    coordinator: Coordinator<'_, S>,
    (space, (call, chance), settling): (SpaceId, (&oleaph_storage::Call, Chance), Settling),
) -> Result<Result<Ran, Abort>, Error> {
    let mut txn = coordinator.begin_for((space, call), None).await;
    let now = coordinator.shards.now();
    let read = ((now, chance), Scout::new(settling));
    let rehearsal = rehearse(coordinator, &mut txn, (space, call), read).await?;
    Ok(rehearsal.map(|rehearsal| Ran {
        touched: txn.into_touched(),
        now,
        rehearsal,
    }))
}

/// Has the shard that holds the first key of `call`, of `space`,
/// run it ahead at `now`, drawing of `chance`, on what was `read`, reading what it lacks of the
/// others.
async fn rehearse<S: Shards>(
    coordinator: Coordinator<'_, S>,
    txn: &mut Across<'_, S>,
    (space, call): (SpaceId, &oleaph_storage::Call),
    ((now, chance), mut read): ((Deadline, Chance), Scout),
) -> Result<Result<Rehearsal, Abort>, Error> {
    let home = txn.part(space, &call.home()).await?;
    let (id, at) = (home.shard.id(), home.draft.read_at());
    for _ in 0..MOST_RUNS {
        let asked = Rehearse::new((at, now), call.clone(), read.clone())
            .ok_or_else(|| Error::Failed("the call is no app's".to_owned()))?
            .drawing_from(chance);
        let asked = Call::Rehearse(Box::new(asked));
        let rehearsed = match coordinator.shards.call(id, asked).await {
            Some(Reply::Rehearsed(rehearsed)) => *rehearsed,
            Some(Reply::Applied(oleaph_storage::Outcome::Aborted(abort))) => {
                return Ok(Err(abort));
            }
            Some(other) => return Err(Error::of(other)),
            None => return Err(Error::Unanswered),
        };
        match rehearsed {
            Rehearsed::Lacks(missing) => txn.supply(space, (&mut read, missing)).await?,
            Rehearsed::Ran(rehearsal) => {
                touch(txn, space, rehearsal.written()).await?;
                return Ok(Ok(rehearsal));
            }
        }
    }
    Err(too_many())
}

/// Starts a part on each shard that holds one of `keys` of `space`.
async fn touch<S: Shards>(
    txn: &mut Across<'_, S>,
    space: SpaceId,
    keys: &[Vec<u8>],
) -> Result<(), Error> {
    for key in keys {
        let _part = txn.part(space, key).await?;
    }
    Ok(())
}

/// Commits a transaction that touched the shards of `touched`, in the
/// order of their keys, as `call`, which ran as `ran` says on `read`, and
/// wrote `written` first, if anything: every shard finds its own part.
async fn claim<S: Shards>(
    coordinator: Coordinator<'_, S>,
    touched: Vec<Touched>,
    call: (SpaceId, oleaph_storage::Call),
    (release, now, chance): (Release, Deadline, Chance),
    (read, written): (Scout, Vec<Vec<u8>>),
) -> Ending {
    let space = call.0;
    let shards: Vec<(Spans, Version)> = touched
        .iter()
        .map(|(_, part)| (part.shard.keys().clone(), part.draft.read_at()))
        .collect();
    let decided = touched.iter().find(|(_, part)| {
        let holds = |key: &Vec<u8>| part.shard.keys().contains(key);
        written.first().is_none_or(holds)
    });
    let Some((primary_shard, first)) = decided else {
        return Ending::Out(Transacted::Committed(Version::ZERO));
    };
    let key = written.first().cloned();
    let key = key.unwrap_or_else(|| first.shard.start().to_vec());
    let ttl = lock_ttl(first.assurance);
    let plan = coordinator.plan(*primary_shard, Primary::new(space, key), ttl);
    let Some(claim) = Claim::new(call, (release, now), read, shards) else {
        return Ending::Out(Transacted::Rejected);
    };
    let claim = claim.drawing_from(chance);
    let leads = awaiting(claim.call(), &touched);
    let prepares = touched
        .into_iter()
        .enumerate()
        .map(|(place, (id, _))| {
            let ahead = Ahead::new(plan.txn(), claim.clone(), place)?;
            let command = Command::Ahead(Box::new(ahead)).encode().ok()?;
            Some((id, command.into_command()))
        })
        .collect::<Option<Vec<Outgoing>>>();
    let changed = Changed::from_iter(written);
    match (prepares, leads) {
        (Some(prepares), Some(leads)) => {
            let prepares = (leads, prepares);
            coordinator.carry_out_after(plan, prepares, changed).await
        }
        (Some(prepares), None) => coordinator.carry_out(plan, prepares, changed).await,
        (None, _) => Ending::Out(Transacted::Rejected),
    }
}

/// The shard of `touched` that holds the first key of `call`, if a shard makes
/// the call itself, of an answer or a message: it alone knows that, and the
/// others prepare their parts once shown that it did.
fn awaiting(call: &oleaph_storage::Call, touched: &[Touched]) -> Option<ShardId> {
    if !call.is_by_shard() {
        return None;
    }
    let home = call.home();
    let mut touched = touched.iter();
    let (id, _) = touched.find(|(_, part)| part.shard.keys().contains(&home))?;
    Some(*id)
}

/// What `call` draws random values of where whoever asks it chooses that.
pub(crate) fn chance_for(call: &oleaph_storage::Call) -> Result<Chance, Error> {
    call.fresh_chance()
        .map_err(|error| Error::Failed(format!("the system has no random bytes: {error}")))
}

/// Why a call that makes more reads than one may was not run.
pub(super) fn too_many() -> Error {
    Error::Failed("the call made more reads than one runs ahead".to_owned())
}
