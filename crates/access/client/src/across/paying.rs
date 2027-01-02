//! Calls of apps across shards that await the answers to requests, and wait for
//! others that do.
//!
//! What a call touches is held by the leader of each shard before a request
//! that cannot be taken back is sent, and until the call is done. That is
//! `specs/payments/spread.qnt`; what one leader does by itself is
//! `specs/payments/payments.qnt`.

use std::collections::BTreeSet;

use futures_util::future::join_all;
use oleaph_logs::RequestId;
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Deadline, Destinations, Metered, Outcome, Touches, Wanted};
use oleaph_watches::Footing;

use super::resolve::clear;
use super::{Caller, Placed, Turn};
use crate::remote::{Asked, Call, Grasp, Holding, Reply};
use crate::shards::fetching::{Fetching, LASTS};
use crate::shards::{Error, Shards};

/// A call of an app on crash fault tolerant shards, as it runs again and again
/// until it is done.
#[derive(Debug)]
pub(crate) struct Paying<'call> {
    call: oleaph_storage::Call,
    /// Its place among all calls.
    number: RequestId,
    /// What sends its requests, if anything does.
    fetching: Option<Fetching<'call>>,
    /// Until when it may wait for others, unless its requests say.
    until: Deadline,
    asking: Asking,
    /// The shards that may hold something for it.
    held: BTreeSet<ShardId>,
    /// What it had touched as it last sent a request that cannot be taken back.
    paid_for: Option<Touches>,
}

/// How a call asks the leaders of its shards to hold its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asking {
    AtOnce,
    /// One after another, in the order of the shards, as another was in its way
    /// before: two that ask at once may turn each other away for ever.
    InTurn,
}

/// What is to be done next with a call that awaits answers.
#[derive(Debug)]
pub(crate) enum Next {
    /// It runs again.
    Again,
    /// It runs again after a pause, as this was in its way.
    Pause(Abort),
    /// It came to this.
    Done(Metered),
}

/// What the shards said of the keys of a call.
enum Stood {
    /// They are held, and as the call read them. Its app may call out to these
    /// places.
    Stands(Destinations),
    /// Others hold some: the first of them on each shard.
    Barred(Vec<(ShardId, RequestId)>),
    /// Some changed, or are about to.
    Changed(ShardId, Abort),
}

impl<'call> Paying<'call> {
    /// `call`, whose requests are sent by `fetching`, if they are, and that has
    /// this `number` among all calls.
    pub(crate) fn new(
        (call, number): (&oleaph_storage::Call, RequestId),
        fetching: Option<Fetching<'call>>,
        now: Deadline,
    ) -> Self {
        let held = fetching.as_ref().and_then(Fetching::stopped_on);
        Self {
            call: call.clone(),
            number,
            fetching,
            until: now.after(LASTS),
            asking: Asking::AtOnce,
            held: held.into_iter().collect(),
            paid_for: None,
        }
    }

    /// The call, with the answers that came so far.
    pub(crate) fn call(&self) -> oleaph_storage::Call {
        let fetching = self.fetching.as_ref();
        fetching.map_or_else(|| self.call.clone(), Fetching::call)
    }

    fn caller(&self) -> Caller {
        let footing = self.fetching.as_ref().map(Fetching::footing);
        (self.number, footing.unwrap_or(Footing::New))
    }

    /// Whether it may run again after `error`, which leaves open whether it
    /// wrote, and has what it paid for before.
    pub(crate) fn outlives(&self, error: &Error, now: Deadline) -> bool {
        let fetching = self.fetching.as_ref();
        fetching.is_some_and(|fetching| fetching.outlives(error, now))
    }

    /// Until when it may wait for others.
    fn until(&self) -> Deadline {
        let fetching = self.fetching.as_ref();
        fetching.map_or(self.until, Fetching::until)
    }

    /// How its next run waits for others.
    pub(crate) fn turn(&self) -> Turn {
        Turn {
            caller: self.caller(),
            paid_for: self.paid_for.clone(),
        }
    }

    /// `came`, what it came to, with the fuel that all its runs burned.
    pub(crate) fn whole(&self, came: Metered) -> Metered {
        match &self.fetching {
            Some(fetching) => fetching.metered(came),
            None => came,
        }
    }

    /// Asks the leader of `shard`.
    async fn ask(&self, shards: &impl Shards, shard: ShardId, asked: Asked) -> Option<Reply> {
        let holding = Holding::new(self.caller(), asked);
        shards.call(shard, Call::Hold(Box::new(holding))).await
    }

    /// Asks the leaders of all that may hold something for it at once.
    async fn ask_all(&self, shards: &impl Shards, asked: fn() -> Asked) -> Vec<Option<Reply>> {
        let asking = self.held.iter();
        join_all(asking.map(|shard| self.ask(shards, *shard, asked()))).await
    }

    /// Lets go of all that is held for it.
    pub(crate) async fn release(&mut self, shards: &impl Shards) {
        let _told = self.ask_all(shards, || Asked::Release).await;
        self.held.clear();
    }

    /// Waits for `other`, which something is held for on `shard`. If it paid
    /// nothing, it holds nothing meanwhile.
    ///
    /// # Errors
    ///
    /// [`Error::Contended`] when it may wait no longer, and
    /// [`Error::Unanswered`] when the shard does not say.
    pub(crate) async fn wait(
        &mut self,
        shards: &impl Shards,
        (shard, other): (ShardId, RequestId),
    ) -> Result<(), Error> {
        self.wait_for(shards, &[(shard, other)]).await
    }

    /// Whether it has `other` pass where both paid: nobody waits for itself.
    fn comes_after(&self, other: &RequestId) -> bool {
        self.number.cmp(other).is_gt()
    }

    async fn wait_for(
        &mut self,
        shards: &impl Shards,
        others: &[(ShardId, RequestId)],
    ) -> Result<(), Error> {
        let Some((shard, other)) = others.first().filter(|_| shards.now() < self.until()) else {
            return Err(Error::Contended);
        };
        match self.caller().1 {
            Footing::New => {
                self.release(shards).await;
                self.asking = Asking::InTurn;
            }
            // Of those that paid and wait for each other, one waits for one
            // that comes before it: that one has the others pass.
            Footing::Paid if others.iter().any(|(_, each)| self.comes_after(each)) => {
                let _told = self.ask_all(shards, || Asked::Yield).await;
            }
            Footing::Paid => {}
        }
        match self.ask(shards, *shard, Asked::Outlast(*other)).await {
            Some(Reply::Grasped(Grasp::Done)) => Ok(()),
            Some(reply) => Err(Error::of(reply)),
            None => Err(Error::Unanswered),
        }
    }

    /// Sends what it `wanted`, having `touched` this, once the shards hold
    /// that if the requests cannot be taken back.
    ///
    /// # Errors
    ///
    /// As [`Paying::wait`], and what a shard says that does not hold the keys.
    pub(crate) async fn meet(
        &mut self,
        shards: &impl Shards,
        (wanted, touched): (&Wanted, Vec<Placed>),
    ) -> Result<Next, Error> {
        let places = if wanted.only_reads() {
            self.renewed(shards, &touched).await?
        } else {
            let all = all_of(&touched);
            match self.take(shards, touched).await? {
                Stood::Stands(places) => {
                    self.paid_for = Some(all);
                    places
                }
                Stood::Barred(others) => {
                    self.wait_for(shards, &others).await?;
                    return Ok(Next::Again);
                }
                Stood::Changed(shard, abort) => {
                    clear(shards, shard, &abort).await;
                    return Ok(Next::Pause(abort));
                }
            }
        };
        let Some(fetching) = &mut self.fetching else {
            return Ok(Next::Pause(Abort::Wanting));
        };
        let Err(refused) = fetching.send(shards, (wanted, &places)).await else {
            return Ok(Next::Again);
        };
        // What its app replied to a request that is not sent.
        Ok(if let Outcome::Called { reply, burned, .. } = refused {
            Next::Done(self.whole(Metered::new(reply, burned)))
        } else {
            Next::Pause(Abort::Wanting)
        })
    }

    /// Where its app may call out to, as one of its shards says, while all
    /// that is held for it is held for longer.
    async fn renewed(
        &self,
        shards: &impl Shards,
        touched: &[Placed],
    ) -> Result<Destinations, Error> {
        let Some((first, _)) = touched.first() else {
            return Err(Error::Unanswered);
        };
        let others = self.held.iter().filter(|held| *held != first);
        let all = std::iter::once(first).chain(others);
        let told = join_all(all.map(|shard| self.ask(shards, *shard, Asked::Renew))).await;
        match told.into_iter().next().flatten() {
            Some(Reply::Grasped(Grasp::Stands(places))) => Ok(places),
            Some(reply) => Err(Error::of(reply)),
            None => Err(Error::Unanswered),
        }
    }

    /// Asks the leader of `shard` to hold what `part` touches.
    async fn take_on(
        &self,
        shards: &impl Shards,
        (shard, part): Placed,
    ) -> (ShardId, Option<Reply>) {
        (shard, self.ask(shards, shard, Asked::Take(part)).await)
    }

    /// Has the leader of each shard hold what it `touched` there.
    async fn take(
        &mut self,
        shards: &impl Shards,
        mut touched: Vec<Placed>,
    ) -> Result<Stood, Error> {
        touched.sort_by_key(|(shard, _)| *shard);
        let at_once = match self.asking {
            Asking::AtOnce => touched.len().max(1),
            Asking::InTurn => 1,
        };
        let mut places = Destinations::default();
        while !touched.is_empty() {
            let rest = touched.split_off(at_once.min(touched.len()));
            let now = std::mem::replace(&mut touched, rest);
            let wants = |(_, part): &&Placed| !part.transaction().is_empty();
            let holders: Vec<ShardId> = now.iter().filter(wants).map(|(shard, _)| *shard).collect();
            let asking = now.into_iter().map(|placed| self.take_on(shards, placed));
            let told = join_all(asking).await;
            self.held.extend(holders);
            match stood(told)? {
                Stood::Stands(those) => places = those,
                other @ (Stood::Barred(_) | Stood::Changed(..)) => return Ok(other),
            }
        }
        Ok(Stood::Stands(places))
    }
}

/// What the shards, which `told` this, say together.
fn stood(told: Vec<(ShardId, Option<Reply>)>) -> Result<Stood, Error> {
    let mut barred = Vec::new();
    let mut stood = Stood::Stands(Destinations::default());
    for (shard, reply) in told {
        match reply {
            Some(Reply::Grasped(Grasp::Stands(those))) => {
                if let Stood::Stands(places) = &mut stood {
                    *places = those;
                }
            }
            Some(Reply::Grasped(Grasp::Barred(other))) => barred.push((shard, other)),
            Some(Reply::Refused(abort)) => stood = Stood::Changed(shard, abort),
            Some(reply) => return Err(Error::of(reply)),
            None => return Err(Error::Unanswered),
        }
    }
    Ok(if barred.is_empty() {
        stood
    } else {
        Stood::Barred(barred)
    })
}

/// What `touched` says was touched on all shards together.
fn all_of(touched: &[Placed]) -> Touches {
    let mut all = Touches::default();
    for (_, part) in touched {
        all.add(&Touches::of_transaction(part.transaction()));
    }
    all
}
