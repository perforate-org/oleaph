//! The HTTP requests that a call of an app sends and awaits.
//!
//! The call stops at them, and whoever makes it sends them and makes it again
//! with the answers. What is held for it meanwhile is its shard's to tell.

use std::fmt;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_storage::{
    Answers, Call, Deadline, Destinations, Fetched, Interpreted, Outcome, Request, Stamp, Version,
    Wanted,
};

use crate::remote::Reply;
use crate::shards::Shards;
use crate::shards::results::Later;

/// How long a call that awaits answers may take, all its runs together.
const LASTS: Duration = Duration::from_secs(30);

/// How long one request may take.
const PATIENCE: Duration = Duration::from_secs(10);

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
pub(super) struct Fetching<'call> {
    fetches: &'call dyn Fetches,
    call: Call,
    /// Until when it may run.
    until: Deadline,
    answers: Answers,
}

impl<'call> Fetching<'call> {
    /// `call` of an app, made at `now`, whose requests `fetches`
    /// sends.
    pub(super) fn new(fetches: &'call dyn Fetches, call: Call, now: Deadline) -> Self {
        Self {
            fetches,
            call,
            until: now.after(LASTS),
            answers: Answers::default(),
        }
    }

    /// The call, with the answers that came so far.
    pub(super) fn call(&self) -> Call {
        self.call.clone().hearing(self.answers.clone())
    }

    /// Whether it may run no longer at `now`.
    pub(super) fn is_over(&self, now: Deadline) -> bool {
        now >= self.until
    }

    /// `reply`, to the call, with the fuel that all its runs burned.
    pub(super) fn whole(&self, reply: Reply) -> Reply {
        match reply {
            Reply::Applied(Outcome::Called { at, reply, burned }) => {
                let burned = burned.saturating_add(self.answers.burned());
                Reply::Applied(Outcome::Called { at, reply, burned })
            }
            other @ (Reply::Map { .. } | _) => other,
        }
    }

    /// Sends what it stopped for.
    ///
    /// # Errors
    ///
    /// What the call comes to when it may send no more.
    pub(super) async fn send(
        &mut self,
        shards: &impl Shards,
        wanted: &Wanted,
    ) -> Result<(), Outcome> {
        let sent = self.answers.count().saturating_add(wanted.requests().len());
        if sent > Wanted::MOST {
            let why = format!(
                "ERR the app sent more than {} HTTP requests in a call",
                Wanted::MOST
            );
            return Err(Outcome::Called {
                at: Stamp::new(Version::ZERO, shards.now()),
                reply: Interpreted::Failed(why.into_bytes()),
                burned: wanted.burned(),
            });
        }
        let left = self.until.nanos().saturating_sub(shards.now().nanos());
        let patience = PATIENCE.min(Duration::from_nanos(left));
        let fetches = self.fetches;
        let sending = wanted.requests().map(|(want, name, request)| async move {
            let places = wanted.places();
            let answer = fetches.fetch(places, (name, request), patience).await;
            (want, shards.now(), answer)
        });
        let came = join_all(sending).await;
        let answers = std::mem::take(&mut self.answers).after(wanted);
        self.answers = came
            .into_iter()
            .fold(answers, |mut answers, (want, at, answer)| {
                answers.hear(want, at, answer);
                answers
            });
        Ok(())
    }
}
