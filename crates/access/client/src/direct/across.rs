//! Calls of apps whose keys lie on more than one shard.

use std::iter;
use std::sync::Arc;

use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{Abort, Access, Call, Command, Deadline, Kept, Metered};

use super::Direct;
use super::outcome::{called, misrouted, outrun};
use crate::across::ahead::{self, Came, Place};
use crate::across::paying::{Next, Paying};
use crate::across::{Coordinator, Ending, Transacted};
use crate::shards::fetching::Fetching;
use crate::shards::pauses::pauses;
use crate::shards::results::Results;
use crate::shards::{Error, Shards};

/// How often a call across shards is run on results that are kept, before it
/// works them all out itself: one that another write came before each time.
const WITH_RESULTS: usize = 2;

/// Runs `call` of an app, whose keys lie on more than one shard, ahead in a
/// transaction across them, and commits what it wrote: what it
/// replied. A transaction that a write to a key it read came before
/// runs again, on the new value; and one that another took the number of a
/// vertex from, with its vertices elsewhere.
///
/// Its requests are sent by `fetching`, if they are, which one shard may have
/// run before.
///
/// No one shard gives it its place among the others, so here it is
/// [told apart](Call::told_apart), once for every run.
pub(super) async fn run_across<S: Shards>(
    direct: Direct<'_, S>,
    space: SpaceId,
    call: &Call,
    fetching: Option<Fetching<'_>>,
) -> Result<Metered, Error> {
    let shards = direct.shards;
    let told = match &fetching {
        Some(fetching) => fetching.call(),
        None => call
            .clone()
            .told_apart(shards.next_txn().get().to_le_bytes()),
    };
    // Where a committee keeps the shards, nobody holds anything for a call.
    let mut paying = (shards.assurance(space) == Some(Assurance::Cft))
        .then(|| Paying::new(&told, fetching, shards.now()))
        .flatten();
    let came = run_until(direct, (space, &told), &mut paying).await;
    if let Some(paying) = &mut paying {
        paying.release(shards).await;
    }
    came
}

/// What became of one run of a call.
enum Ran {
    Done(Metered),
    /// It runs again at once.
    Again,
    /// It runs again after a pause, unless it did so often enough: then this is
    /// what it comes to.
    Pause(Error),
}

/// Runs `call` of `space` again and again until it is done.
async fn run_until<S: Shards>(
    direct: Direct<'_, S>,
    (space, call): (SpaceId, &Call),
    paying: &mut Option<Paying<'_>>,
) -> Result<Metered, Error> {
    let shards = direct.shards;
    let app = call.app_name().ok_or_else(|| {
        Error::Failed("the keys the call may touch lie on more than one shard".to_owned())
    })?;
    let barred = shards.paused(space, app);
    if let Some(until) = call.paused(&barred, shards.now()) {
        return Err(Error::Refused(Abort::Paused(until)));
    }
    let mut settling = shards.settling(None);
    let mut pauses = pauses();
    // One whose results change all the while does without in the end.
    let mut results = iter::repeat_n(direct.results, WITH_RESULTS);
    loop {
        let again = paying.as_ref().map(Paying::call);
        let call = again.as_ref().unwrap_or(call);
        let place = place(direct, (space, call), results.next().flatten())?;
        let turn = paying.as_ref().map(Paying::turn);
        let coordinator = Coordinator::new(shards);
        let ran = ahead::run(coordinator, (space, turn), (call, settling), place).await;
        let ran = match ran {
            Ok(Ok(Came::Ended(_, Ending::Refused(abort)))) if abort != Abort::Delivered => {
                settling = shards.settling(Some((settling, &abort)));
                Ran::Pause(outrun(abort)?)
            }
            Ok(Ok(Came::Ended(came, ending))) => {
                ended(direct, (space, call), paying, (came, ending)).await?
            }
            Ok(Ok(Came::Awaits(wanted, touched))) => match paying {
                Some(paying) => match paying.meet(shards, (&wanted, touched)).await {
                    Ok(Next::Again) => Ran::Again,
                    Ok(Next::Pause(abort)) => Ran::Pause(outrun(abort)?),
                    Ok(Next::Done(came)) => Ran::Done(came),
                    Err(error) => moved(direct, space, error).await?,
                },
                None => return Err(Error::Refused(Abort::Wanting)),
            },
            Ok(Ok(Came::Leans)) => {
                results = iter::repeat_n(None, 0);
                Ran::Again
            }
            // What stopped it may be what it did itself, as it was
            // delivered before.
            Ok(Err(abort)) => {
                let before = recall(direct, space, call).await?;
                let (recalled, _at) = before.ok_or(Error::Refused(abort))?;
                Ran::Done(recalled)
            }
            Err(error) => moved(direct, space, error).await?,
        };
        let error = match ran {
            Ran::Done(came) => return Ok(came),
            Ran::Again => continue,
            Ran::Pause(error) => error,
        };
        let Some(pause) = pauses.next() else {
            return Err(error);
        };
        shards.pause(pause).await;
    }
}

/// What is next once `call` of `space` `came` to its end, and its transaction
/// came out so.
async fn ended<S: Shards>(
    direct: Direct<'_, S>,
    (space, call): (SpaceId, &Call),
    paying: &mut Option<Paying<'_>>,
    (came, ending): (Metered, Ending),
) -> Result<Ran, Error> {
    Ok(match ending {
        Ending::Out(Transacted::Committed(_)) => Ran::Done(match paying {
            Some(paying) => paying.whole(came),
            None => came,
        }),
        Ending::Out(Transacted::Aborted) => Ran::Pause(Error::Contended),
        Ending::Out(Transacted::Rejected) => return Err(Error::TooLarge),
        Ending::Out(Transacted::Barred(why)) => return Err(Error::Refused(why.into())),
        Ending::Out(Transacted::Unknown) => return Err(Error::Uncertain),
        Ending::Refused(Abort::Delivered) => match recall(direct, space, call).await? {
            Some((recalled, _at)) => Ran::Done(recalled),
            None => Ran::Pause(Error::Contended),
        },
        Ending::Refused(abort) => Ran::Pause(outrun(abort)?),
        Ending::InTheWay(shard, other) => match paying {
            Some(paying) => match paying.wait(direct.shards, (shard, other)).await {
                Ok(()) => Ran::Again,
                Err(error) => moved(direct, space, error).await?,
            },
            None => Ran::Pause(Error::Contended),
        },
    })
}

/// What is next after `error`, if trying again could pass it: a shard of
/// `space` split, or gave keys away.
async fn moved<S: Shards>(
    direct: Direct<'_, S>,
    space: SpaceId,
    error: Error,
) -> Result<Ran, Error> {
    let error = misrouted(error)?;
    // The call may be the first to hear that its keys moved.
    let _shards = direct.shards.refresh_of(space).await;
    Ok(Ran::Pause(error))
}

/// Where `call` of `space` runs ahead, if `results` keeps those that it may
/// find.
///
/// Only crash fault tolerant shards take this client's word for what a call
/// writes. One that only reads runs here on others too, if that is where
/// results are kept and this client has what runs it: they look whether all
/// that it read stands still, as they do for any transaction.
fn place<'shards, S: Shards>(
    direct: Direct<'shards, S>,
    (space, call): (SpaceId, &Call),
    results: Option<&'shards Arc<dyn Results>>,
) -> Result<Place<'shards>, Error> {
    let kept = || kept(direct.shards, (space, call));
    if direct.shards.assurance(space) == Some(Assurance::Cft) {
        return Ok(Place::Here(Box::new(kept()?), results));
    }
    let results = results.filter(|_| call.access() == Access::Read);
    let here = results.and_then(|results| {
        let kept = kept().ok().filter(|kept| kept.body().is_some())?;
        Some(Place::Here(Box::new(kept), Some(results)))
    });
    Ok(here.unwrap_or(Place::Home))
}

/// The version of its app that `call` of `space` runs.
fn kept(shards: &impl Shards, (space, call): (SpaceId, &Call)) -> Result<Kept, Error> {
    let installed = call
        .app_name()
        .and_then(|app| shards.installed(space, app))
        .and_then(|(kept, allowance)| {
            let release = kept.release(call.edition(), || call.person())?;
            Some((release, allowance))
        });
    let (release, allowance) = installed.ok_or(Error::Refused(Abort::Uninstalled))?;
    let body = oleaph_storage::module(release.digest());
    Ok(Kept::installed(body, allowance, release))
}

/// What `call`, across shards, replied when it was made before, as the
/// shard of its first key tells: `None` when it is not one that runs
/// once, or that shard tells of no such reply. And what that shard's
/// clock shows as it tells.
pub(super) async fn recall<S: Shards>(
    direct: Direct<'_, S>,
    space: SpaceId,
    call: &Call,
) -> Result<Option<(Metered, Deadline)>, Error> {
    if call.cause().is_none() {
        return Ok(None);
    }
    let shard = direct.locate(space, &call.home())?;
    let asked = Command::Call(call.clone());
    let told = direct.propose(shard, asked, called).await;
    let told = told.ok().and_then(Result::ok);
    Ok(told.map(|(ran, at)| (ran, at.moment())))
}
