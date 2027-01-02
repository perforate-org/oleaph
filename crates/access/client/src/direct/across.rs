//! Calls of apps whose keys lie on more than one shard.

use std::iter;
use std::sync::Arc;

use oleaph_logs::RequestId;
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Abort, Access, Allowance, Call, Command, Deadline, Kept, Metered, Random, Release, Wanted,
};

use super::fast::{proposed, refused};
use super::outcome::{Promised, called, misrouted, outrun, promised, settled};
use crate::across::ahead::{self, Came, Place};
use crate::across::paying::{Next, Paying};
use crate::across::{Coordinator, Ending, Placed, Transacted};
use crate::shards::fetching::Fetching;
use crate::shards::pauses::{MOST_PAUSE, pauses};
use crate::shards::results::Results;
use crate::shards::{Error, Shards};

/// How often a call across shards is run on results that are kept, before it
/// works them all out itself: one that another write came before each time.
const WITH_RESULTS: usize = 2;

/// What became of one run of a call.
enum Ran {
    Done(Metered),
    /// It runs again at once.
    Again,
    /// It runs again after a pause, unless it did so often enough: then this is
    /// what it comes to.
    Pause(Error),
}

/// What runs calls of apps whose keys lie on several of its shards.
#[derive(Debug)]
pub(super) struct Spread<'shards, S> {
    shards: &'shards S,
    /// Where the results that calls leave for each other are kept, if they are.
    results: Option<&'shards Arc<dyn Results>>,
}

impl<S> Clone for Spread<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Spread<'_, S> {}

impl<'shards, S: Shards> Spread<'shards, S> {
    /// One that runs them on `shards`, with the `results` kept there.
    pub(super) const fn new(
        shards: &'shards S,
        results: Option<&'shards Arc<dyn Results>>,
    ) -> Self {
        Self { shards, results }
    }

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
    ///
    /// One that draws random values, or awaits an answer, where its shards trust no
    /// coordinator comes to nothing at first, and then runs with a value that it is
    /// given, and as the one call that was.
    pub(super) async fn run(
        self,
        space: SpaceId,
        call: &Call,
        fetching: Option<Fetching<'_>>,
    ) -> Result<Metered, Error> {
        // Most calls lie on one shard, and need no room for this.
        Box::pin(self.run_told(space, call, fetching)).await
    }

    async fn run_told(
        self,
        space: SpaceId,
        call: &Call,
        fetching: Option<Fetching<'_>>,
    ) -> Result<Metered, Error> {
        let shards = self.shards;
        let number = shards.next_txn().get().to_le_bytes();
        let told = fetching
            .as_ref()
            .map_or_else(|| call.clone().told_apart(number), Fetching::call);
        // Where a committee keeps the shards, nobody holds anything for a call.
        let mut paying = (shards.assurance(space) == Some(Assurance::Cft)).then(|| {
            let number = told.request().unwrap_or_else(|| RequestId::hashed(number));
            Paying::new((&told, number), fetching, shards.now())
        });
        let came = loop {
            let came = self.run_until((space, &told), &mut paying).await;
            let outlives = |error| {
                let paying = paying.as_ref();
                paying.is_some_and(|paying| paying.outlives(error, shards.now()))
            };
            if !came.as_ref().is_err_and(outlives) {
                break came;
            }
            shards.pause(MOST_PAUSE).await;
        };
        if let Some(paying) = &mut paying {
            paying.release(shards).await;
        }
        let is_to_be_pledged = match &came {
            Err(Error::Refused(Abort::Undrawn)) => told.draw().is_none(),
            // What is answered is for a call that runs once.
            Err(Error::Refused(Abort::Wanting)) => paying.is_none() && told.cause().is_none(),
            _ => false,
        };
        if is_to_be_pledged {
            return self.run_drawn(space, &told).await;
        }
        came
    }

    /// Runs `call` of `space`, which draws random values or awaits an answer, where
    /// its shards trust no coordinator: with one that the shard of its first key gives, whose
    /// members run it too. So what this client does not learn of is uncertain.
    async fn run_drawn(self, space: SpaceId, call: &Call) -> Result<Metered, Error> {
        let pledge = match self.pledged(space, call).await? {
            Promised::Ran(came) => return Ok(came),
            Promised::Pledged(pledge) => pledge,
        };
        let given = call.clone().pledged(&pledge);
        let went_on = self.run_until((space, &given), &mut None).await;
        went_on.map_err(|_stopped| Error::Uncertain)
    }

    /// The random value that the shard of the first key of `call`, of `space`, gives
    /// it, with the pledge that it runs; or what it came to, if it ran before.
    async fn pledged(self, space: SpaceId, call: &Call) -> Result<Promised, Error> {
        let shards = self.shards;
        let asks = call.clone().drawing(Some(Random::Wanted));
        let mut pauses = pauses();
        loop {
            let home = shards.locate(space, &call.home());
            let shard = home.ok_or(Error::Unmapped(space))?;
            let reply = proposed(shards, shard, Command::Call(asks.clone())).await;
            let error = match reply.and_then(|reply| settled(reply, promised)) {
                Ok(Ok(promised)) => return Ok(promised),
                Ok(Err(abort)) => refused(shards, shard, abort).await?,
                Err(error) => {
                    let error = misrouted(error)?;
                    let _shards = shards.refresh_of(space).await;
                    error
                }
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            shards.pause(pause).await;
        }
    }

    /// Runs `call` of `space` again and again until it is done.
    async fn run_until(
        self,
        (space, call): (SpaceId, &Call),
        paying: &mut Option<Paying<'_>>,
    ) -> Result<Metered, Error> {
        let shards = self.shards;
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
        let mut results = iter::repeat_n(self.results, WITH_RESULTS);
        loop {
            let again = paying.as_ref().map(Paying::call);
            let call = again.as_ref().unwrap_or(call);
            let place = self.place((space, call), results.next().flatten())?;
            let turn = paying.as_ref().map(Paying::turn);
            let coordinator = Coordinator::new(shards);
            let ran = ahead::run(coordinator, (space, turn), (call, settling), place).await;
            let ran = match ran {
                Ok(Ok(Came::Ended(_, Ending::Refused(abort)))) if abort != Abort::Delivered => {
                    settling = shards.settling(Some((settling, &abort)));
                    Ran::Pause(outrun(abort)?)
                }
                Ok(Ok(Came::Ended(came, ending))) => {
                    self.ended((space, call), paying, (came, ending)).await?
                }
                Ok(Ok(Came::Awaits(..))) if paying.is_none() => {
                    // Its members send a request, and make the call.
                    results = iter::repeat_n(None, 0);
                    Ran::Again
                }
                Ok(Ok(Came::Awaits(wanted, touched))) => {
                    let wants = (&*wanted, touched);
                    self.awaits((space, call), paying, wants).await?
                }
                Ok(Ok(Came::Leans)) => {
                    results = iter::repeat_n(None, 0);
                    Ran::Again
                }
                // What stopped it may be what it did itself, as it was
                // delivered before.
                Ok(Err(abort)) => {
                    let before = self.recall(space, call).await?;
                    let (recalled, _at) = before.ok_or(Error::Refused(abort))?;
                    Ran::Done(recalled)
                }
                Err(error) => self.moved(space, error).await?,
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

    /// What is next once `call` of `space` awaits the answers to `wanted`, and
    /// touched this on each shard.
    async fn awaits(
        self,
        (space, call): (SpaceId, &Call),
        paying: &mut Option<Paying<'_>>,
        (wanted, touched): (&Wanted, Vec<Placed>),
    ) -> Result<Ran, Error> {
        let Some(paying) = paying else {
            return Err(Error::Refused(Abort::Wanting));
        };
        // What it paid for before is not paid for again.
        if !wanted.only_reads()
            && let Some((recalled, _at)) = self.recall(space, call).await?
        {
            return Ok(Ran::Done(recalled));
        }
        Ok(match paying.meet(self.shards, (wanted, touched)).await {
            Ok(Next::Again) => Ran::Again,
            Ok(Next::Pause(abort)) => Ran::Pause(outrun(abort)?),
            Ok(Next::Done(came)) => Ran::Done(came),
            Err(error) => self.moved(space, error).await?,
        })
    }

    /// What is next once `call` of `space` `came` to its end, and its transaction
    /// came out so.
    async fn ended(
        self,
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
            Ending::Refused(Abort::Delivered) => match self.recall(space, call).await? {
                Some((recalled, _at)) => Ran::Done(recalled),
                None => Ran::Pause(Error::Contended),
            },
            Ending::Refused(abort) => Ran::Pause(outrun(abort)?),
            Ending::InTheWay(shard, other) => match paying {
                Some(paying) => match paying.wait(self.shards, (shard, other)).await {
                    Ok(()) => Ran::Again,
                    Err(error) => self.moved(space, error).await?,
                },
                None => Ran::Pause(Error::Contended),
            },
        })
    }

    /// What is next after `error`, if trying again could pass it: a shard of
    /// `space` split, or gave keys away.
    async fn moved(self, space: SpaceId, error: Error) -> Result<Ran, Error> {
        let error = misrouted(error)?;
        // The call may be the first to hear that its keys moved.
        let _shards = self.shards.refresh_of(space).await;
        Ok(Ran::Pause(error))
    }

    /// Where `call` of `space` runs ahead, if `results` keeps those that it may
    /// find.
    ///
    /// Only crash fault tolerant shards take this client's word for what a call
    /// writes. One that only reads runs here on others too, if that is where
    /// results are kept and this client has what runs it: they look whether all
    /// that it read stands still, as they do for any transaction.
    fn place(
        self,
        (space, call): (SpaceId, &Call),
        results: Option<&'shards Arc<dyn Results>>,
    ) -> Result<Place<'shards>, Error> {
        let installed = installed(self.shards, (space, call));
        if self.shards.assurance(space) == Some(Assurance::Cft) {
            let (release, allowance) = installed?;
            let body = oleaph_storage::module(release.digest());
            let kept = Kept::installed(body, allowance, release);
            return Ok(Place::Here(Box::new(kept), results));
        }
        let results = results.filter(|_| call.access() == Access::Read);
        let here = results.and_then(|results| {
            let (release, allowance) = installed.ok()?;
            let body = oleaph_storage::module(release.digest())?;
            let kept = Kept::installed(Some(body), allowance, release);
            Some(Place::Here(Box::new(kept), Some(results)))
        });
        Ok(here.unwrap_or(Place::Home))
    }

    /// What `call`, across shards, replied when it was made before, as the
    /// shard of its first key tells: `None` when it is not one that runs
    /// once, or that shard tells of no such reply. And what that shard's
    /// clock shows as it tells.
    pub(super) async fn recall(
        self,
        space: SpaceId,
        call: &Call,
    ) -> Result<Option<(Metered, Deadline)>, Error> {
        if call.cause().is_none() {
            return Ok(None);
        }
        let home = self.shards.locate(space, &call.home());
        let shard = home.ok_or(Error::Unmapped(space))?;
        let asked = Command::Call(call.clone());
        let reply = proposed(self.shards, shard, asked).await;
        let told = reply.and_then(|reply| settled(reply, called));
        let told = told.ok().and_then(Result::ok);
        Ok(told.map(|(ran, at)| (ran, at.moment())))
    }
}

/// The version of its app that `call` of `space` runs, and what that may use.
fn installed(
    shards: &impl Shards,
    (space, call): (SpaceId, &Call),
) -> Result<(Release, Allowance), Error> {
    let installed = call
        .app_name()
        .and_then(|app| shards.installed(space, app))
        .and_then(|(kept, allowance)| {
            let release = kept.release(call.edition(), || call.person())?;
            Some((release, allowance))
        });
    installed.ok_or(Error::Refused(Abort::Uninstalled))
}
