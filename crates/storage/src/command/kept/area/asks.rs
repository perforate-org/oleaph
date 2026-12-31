//! What a call of an app of an area asks for beside its writes: keys of the area
//! say each, the [requests](super::requests) to the web apart from the
//! [rest](super::timers).

use super::requests::{Inquiry, MOST, Requests};
use super::timers::{Timer, Timers};
use crate::across::Deadline;
use crate::command::app::AppName;
use crate::command::outcall::{OutcallId, Sent};
use crate::command::txn::WriteBatch;
use crate::outcome::Abort;
use crate::span::{End, Prefix};
use crate::version::Version;

/// Where an area keeps what its apps ask for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asks<'a>(&'a Prefix);

impl<'a> Asks<'a> {
    /// That of `area`.
    pub(crate) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// The most requests that it may await answers to at once.
    pub(crate) const MOST: usize = MOST;

    /// Where the keys of its timers lie, and those of the requests it awaits
    /// answers to, each of which is a timer too.
    pub(crate) fn timers(self) -> [(Vec<u8>, End); 2] {
        [Timers::of(self.0).span(), self.requests()]
    }

    /// The timer that `entry`, a key and what it holds, is of.
    pub(crate) fn timer(self, entry: (&[u8], &[u8])) -> Option<Timer> {
        Timer::read(self.0, entry)
    }

    /// Where the keys of the requests it awaits answers to lie.
    pub(crate) fn requests(self) -> (Vec<u8>, End) {
        Requests::of(self.0).span()
    }

    /// The request that `entry`, a key and what it holds, is of.
    pub(crate) fn request(self, entry: (&[u8], &[u8])) -> Option<Inquiry> {
        Inquiry::read(self.0, entry)
    }

    /// `writes`, which also has the shard go on with the data of `app` at `due`.
    pub(crate) fn go_on(self, writes: WriteBatch, on: (&AppName, Deadline)) -> WriteBatch {
        Timers::of(self.0).go_on(writes, on)
    }

    /// `writes`, and what the call which makes them `sent`, applied at `at` on
    /// the shard's clock `now`, each under a key that is not `held`: one that
    /// came from another shard with the area may have the name that this one is
    /// to get.
    ///
    /// # Errors
    ///
    /// When `held` cannot tell. The inner error is [`Abort::Full`] when one is
    /// too long to write down.
    pub(crate) fn note<E>(
        self,
        mut writes: WriteBatch,
        ((at, now), sent): ((Version, Deadline), Vec<Sent>),
        mut held: impl FnMut(&[u8]) -> Result<bool, E>,
    ) -> Result<Result<WriteBatch, Abort>, E> {
        let mut index = 0_u32;
        for timer in sent {
            let place = |which| {
                let id = OutcallId::new(at, which);
                match timer.outcall().request() {
                    Some(_) => Requests::of(self.0).key(now, id),
                    None => Timers::of(self.0).key(timer.outcall().due().unwrap_or(now), id),
                }
            };
            let mut key = place(index);
            while held(&key)? {
                index = index.saturating_add(1);
                key = place(index);
            }
            index = index.saturating_add(1);
            let mut value = Vec::new();
            if timer.encode(&mut value).is_err() {
                return Ok(Err(Abort::Full));
            }
            writes = writes.put(key, value);
        }
        Ok(Ok(writes))
    }
}
