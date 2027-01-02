//! Calls of apps across Byzantine fault tolerant shards: run ahead by the
//! members of one of them, and prepared by each shard from what the call
//! read ([`Claim`]).

mod awaiting;
mod passing;

use std::sync::Arc;

use futures_util::future::join;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, Access, Ahead, Chance, Claim, Command, Deadline, Kept, Metered, Primary, Scout,
    Settling, Spans, TxnId, Version, Wanted,
};

use self::passing::{locked, pass};
use super::telling::caught_up;
use super::{
    Across, Coordinator, Ending, MOST_RUNS, Outgoing, Placed, Plan, Touched, Transacted, Turn,
    lock_ttl,
};
use crate::remote::{Call, Came as At, Rehearsal, Rehearse, Rehearsed, Reply};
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
        // Where it awaits an answer, it stops, for whoever can to ask for that.
        let awaits = call.clone().awaiting();
        let ran = txn
            .run_on(scout, (space, &awaits), (&kept, finds.as_deref()))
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
    let asked = Asked {
        space,
        call,
        chance: chance_for(call)?,
        settling,
    };
    // What this client changed itself is in its way no longer then.
    caught_up(coordinator.shards, |_, changed| changed.meets_call(call)).await;
    let ran = match passing(coordinator, asked, None).await? {
        Ok(ran) => ran,
        Err(abort) => return Ok(Err(abort)),
    };
    let ended = match ran.rehearsal.came() {
        // One that may run twice would ask for the same twice.
        At::Looks | At::Pays if call.cause().is_none() => return Ok(Err(Abort::Wanting)),
        At::Ended(came) if ran.rehearsal.answers().is_none() => came.clone(),
        At::Ended(_) | At::Looks | At::Pays => {
            return Box::pin(awaiting::go_on(coordinator, asked, ran)).await;
        }
    };
    let changed = ran.changed();
    let Some(key) = ran.primary() else {
        return Ok(Ok(Came::Ended(ended, NOTHING)));
    };
    let plan = plan(coordinator, &ran, (space, key));
    let leads = call.is_by_shard();
    let ending = match (plan, leads) {
        (None, _) => NOTHING,
        (Some(plan), leads) => {
            let home = leads.then(|| ran.holder(&call.home())).flatten();
            match (ran.prepares(asked, &plan), home) {
                (Some(prepares), Some(home)) => {
                    let prepares = (home, prepares);
                    coordinator.carry_out_after(plan, prepares, changed).await
                }
                (Some(prepares), None) => coordinator.carry_out(plan, prepares, changed).await,
                (None, _) => Ending::Out(Transacted::Rejected),
            }
        }
    };
    Ok(Ok(Came::Ended(ended, ending)))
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

/// How a transaction comes out that touched no shard.
const NOTHING: Ending = Ending::Out(Transacted::Committed(Version::ZERO));

/// A call that is run ahead at the members of a shard.
#[derive(Debug, Clone, Copy)]
struct Asked<'call> {
    space: SpaceId,
    call: &'call oleaph_storage::Call,
    /// What it draws of.
    chance: Chance,
    settling: Settling,
}

/// A call that ran ahead.
struct Ran {
    /// The shards it touched, in the order of their keys.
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

    fn changed(&self) -> Changed {
        Changed::from_iter(self.rehearsal.written().to_vec())
    }

    /// The shard it touched that holds `key`.
    fn holder(&self, key: &[u8]) -> Option<ShardId> {
        let mut touched = self.touched.iter();
        let (id, _) = touched.find(|(_, part)| part.shard.keys().contains(key))?;
        Some(*id)
    }

    /// The key where its transaction is decided, if it touched any: the first it
    /// wrote, or else the first of the first shard.
    fn primary(&self) -> Option<Vec<u8>> {
        let first = || Some(self.touched.first()?.1.shard.start().to_vec());
        self.rehearsal.written().first().cloned().or_else(first)
    }

    /// What each shard is sent to prepare for the turn of `plan`, which ran as
    /// `asked`: every one finds its own part. `None` when it is too large.
    fn prepares(&self, asked: Asked<'_>, plan: &Plan) -> Option<Vec<Outgoing>> {
        let shards: Vec<(Spans, Version)> = self
            .touched
            .iter()
            .map(|(_, part)| (part.shard.keys().clone(), part.draft.read_at()))
            .collect();
        let call = asked.call.clone();
        let call = match self.rehearsal.answers().cloned() {
            Some(answers) => call.hearing(answers),
            None => call.unanswered(),
        };
        let (release, _came, read) = self.rehearsal.clone().into_parts();
        let claim = Claim::new((asked.space, call), (release, self.now), read, shards)?;
        let claim = claim.drawing_from(asked.chance).at_turn(plan.turn);
        let prepares = self.touched.iter().enumerate().map(|(place, (id, _))| {
            let ahead = Ahead::new(plan.txn(), claim.clone(), place)?;
            let command = Command::Ahead(Box::new(ahead)).encode().ok()?;
            Some((*id, command.into_command()))
        });
        prepares.collect()
    }
}

/// A new transaction of what `ran`, decided at `key` of `space`, if a shard it
/// touched holds that.
fn plan<S: Shards>(
    coordinator: Coordinator<'_, S>,
    ran: &Ran,
    (space, key): (SpaceId, Vec<u8>),
) -> Option<Plan> {
    let shard = ran.holder(&key)?;
    let (_, first) = ran.touched.first()?;
    let ttl = lock_ttl(first.assurance);
    Some(coordinator.plan(shard, Primary::new(space, key), ttl))
}

/// Runs what is `asked` ahead, once those are gone by that are in its way: all
/// but `own`, its transaction, if it has one already.
async fn passing<S: Shards>(
    coordinator: Coordinator<'_, S>,
    asked: Asked<'_>,
    own: Option<TxnId>,
) -> Result<Result<Ran, Abort>, Error> {
    let (shards, space) = (coordinator.shards, asked.space);
    // Boxed, as is what follows a lock: every call's future would hold room
    // for them.
    let locks = Box::pin(locked(shards, space, asked.call.spans().collect()));
    let (ran, mut locks) = join(rehearsed(coordinator, asked), locks).await;
    locks.retain(|(_, key, lock)| {
        let touched = ran.as_ref().ok().and_then(|came| came.as_ref().ok());
        Some(lock.id()) != own && touched.is_none_or(|all| all.touches(key))
    });
    if locks.is_empty() {
        return ran;
    }
    Box::pin(pass(shards, space, locks)).await;
    Box::pin(rehearsed(coordinator, asked)).await
}

/// Runs what is `asked` ahead in a transaction of its own: what it
/// came to, or why it could not run.
async fn rehearsed<S: Shards>(
    coordinator: Coordinator<'_, S>,
    asked: Asked<'_>,
) -> Result<Result<Ran, Abort>, Error> {
    let call = (asked.space, asked.call);
    let mut txn = coordinator.begin_for(call, None).await;
    let now = coordinator.shards.now();
    let read = ((now, asked.chance), Scout::new(asked.settling));
    let rehearsal = rehearse(coordinator, &mut txn, call, read).await?;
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
                return Ok(Ok(*rehearsal));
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

/// What `call` draws random values of where whoever asks it chooses that.
pub(crate) fn chance_for(call: &oleaph_storage::Call) -> Result<Chance, Error> {
    call.fresh_chance()
        .map_err(|error| Error::Failed(format!("the system has no random bytes: {error}")))
}

/// Why a call that makes more reads than one may was not run.
pub(super) fn too_many() -> Error {
    Error::Failed("the call made more reads than one runs ahead".to_owned())
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Digest, Scout};

    use super::{Deadline, Ran};
    use crate::remote::{Came as At, Rehearsal};

    #[test]
    fn a_call_is_decided_where_it_first_wrote_and_changed_all_it_wrote() {
        let wrote = |written: Vec<Vec<u8>>| Ran {
            touched: Vec::new(),
            now: Deadline::ZERO,
            rehearsal: Rehearsal::new(
                Digest::component(b"shop").into(),
                At::Pays,
                Scout::default(),
                written,
            ),
        };
        let ran = wrote(vec![b"m".to_vec(), b"a".to_vec()]);
        assert_eq!(ran.primary().as_deref(), Some(&b"m"[..]));
        let changed = ran.changed();
        assert!(changed.has(b"m") && changed.has(b"a") && !changed.has(b"b"));
        assert_eq!(wrote(Vec::new()).primary(), None, "it touched nothing");
    }
}
