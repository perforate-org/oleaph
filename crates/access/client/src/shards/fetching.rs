//! The HTTP requests that a call of an app sends and awaits.
//!
//! The call stops at them, and whoever makes it sends them and makes it again
//! with the answers. What is held for it meanwhile is its shard's to tell.

use std::fmt;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Addressee, Answers, Call, Chance, Deadline, Destinations, Fetched, Interpreted, Metered,
    Outcome, Request, Stamp, Version, Wanted,
};
use oleaph_watches::Footing;

use crate::remote::{Reply, Stopped};
use crate::shards::results::Later;
use crate::shards::{Error, Shards};

/// How long a call that awaits answers may take, all its runs together.
pub(crate) const LASTS: Duration = Duration::from_secs(30);

/// How long one may that asks a model and holds nothing meanwhile.
const LASTS_WITH_MODELS: Duration = Addressee::Model.patience();

/// Sends the HTTP requests of apps.
pub trait Fetches: fmt::Debug + Send + Sync {
    /// Sends a request, by a name that no other has, for an app that may
    /// call out to these `places`, and waits for the answer for `patience`.
    fn fetch<'of>(
        &'of self,
        places: &'of Destinations,
        sent: (String, &'of Request),
        patience: Duration,
    ) -> Later<'of, Fetched>;
}

/// A call whose requests are sent, and the answers that came so far.
#[derive(Debug)]
pub(crate) struct Fetching<'call> {
    fetches: &'call dyn Fetches,
    call: Call,
    /// When it was first made.
    since: Deadline,
    /// Until when it may run.
    until: Deadline,
    answers: Answers,
    footing: Footing,
    /// The shard that it last stopped on, as it ran on one by itself: that may
    /// hold something for it.
    stopped_on: Option<ShardId>,
}

impl<'call> Fetching<'call> {
    /// `call` of an app, made at `now`, whose requests `fetches`
    /// sends, and which draws of `chance` each time it is made.
    pub(crate) fn new(
        fetches: &'call dyn Fetches,
        (call, chance): (Call, Chance),
        now: Deadline,
    ) -> Self {
        Self {
            fetches,
            call,
            since: now,
            until: now.after(LASTS),
            answers: Answers::from(chance),
            footing: Footing::New,
            stopped_on: None,
        }
    }

    /// The shard that may hold something for it, if it ran on one by itself.
    pub(crate) const fn stopped_on(&self) -> Option<ShardId> {
        self.stopped_on
    }

    /// Whether it sent a request that cannot be taken back.
    pub(crate) const fn footing(&self) -> Footing {
        self.footing
    }

    /// Until when it may run.
    pub(crate) const fn until(&self) -> Deadline {
        self.until
    }

    /// Whether the call is to be made again after `error`, which leaves open
    /// whether it wrote: one that paid is, with the answers that it has, if it
    /// runs once however often it is made.
    pub(crate) fn outlives(&self, error: &Error, now: Deadline) -> bool {
        self.footing == Footing::Paid
            && self.call.cause().is_some()
            && matches!(
                error,
                Error::Uncertain | Error::Unanswered | Error::Contended
            )
            && now < self.until
    }

    /// The call, with the answers that came so far.
    pub(crate) fn call(&self) -> Call {
        self.call.clone().hearing(self.answers.clone())
    }

    /// `came`, what the call came to, with the fuel that all its runs burned.
    pub(crate) fn metered(&self, came: Metered) -> Metered {
        let burned = came.burned().saturating_add(self.answers.burned());
        Metered::new(came.into_reply(), burned)
    }

    /// `reply`, to the call, with the fuel that all its runs burned.
    pub(crate) fn whole(&self, reply: Reply) -> Reply {
        match reply {
            Reply::Applied(Outcome::Called { at, reply, burned }) => {
                let burned = burned.saturating_add(self.answers.burned());
                Reply::Applied(Outcome::Called { at, reply, burned })
            }
            other @ (Reply::Map { .. } | _) => other,
        }
    }

    /// Does what has to be done before it runs again, as it `stopped` on the
    /// `shard` that ran it by itself.
    ///
    /// # Errors
    ///
    /// What the call comes to when it is not to run again.
    pub(crate) async fn resume(
        &mut self,
        shards: &impl Shards,
        (shard, stopped): (ShardId, Stopped),
    ) -> Result<(), Reply> {
        match stopped {
            Stopped::Wants(wanted, places) => {
                self.stopped_on = Some(shard);
                let sent = self.send(shards, (&wanted, &places)).await;
                sent.map_err(Reply::Applied)
            }
            // The leader had it wait for the others before it said so.
            Stopped::InTheWay if shards.now() < self.until => Ok(()),
            Stopped::InTheWay => Err(Reply::Stopped(Stopped::InTheWay)),
        }
    }

    /// Sends what it `wanted`, for an app that may call out to `places`.
    ///
    /// # Errors
    ///
    /// What the call comes to when it may send no more.
    pub(crate) async fn send(
        &mut self,
        shards: &impl Shards,
        (wanted, places): (&Wanted, &Destinations),
    ) -> Result<(), Outcome> {
        let now = shards.now();
        if !wanted.only_reads() {
            self.footing = Footing::Paid;
            // Others wait for what it holds from now on.
            self.until = self.until.min(now.after(LASTS));
        } else if wanted.asks_models() && self.footing == Footing::New {
            self.until = self.since.after(LASTS_WITH_MODELS);
        }
        let Some(mut answers) = self.answers.clone().after(wanted) else {
            let why = format!(
                "ERR the app sent more than {} HTTP requests in a call",
                Wanted::MOST
            );
            return Err(Outcome::Called {
                at: Stamp::new(Version::ZERO, now),
                reply: Interpreted::Failed(why.into_bytes()),
                burned: wanted.burned(),
            });
        };
        let left = Duration::from_nanos(self.until.nanos().saturating_sub(now.nanos()));
        let fetches = self.fetches;
        let sending = wanted.requests().map(|(want, name, request)| async move {
            let patience = request.addressee().patience().min(left);
            let answer = fetches.fetch(places, (name, request), patience).await;
            (want, shards.now(), answer)
        });
        answers.extend(join_all(sending).await);
        self.answers = answers;
        Ok(())
    }
}
