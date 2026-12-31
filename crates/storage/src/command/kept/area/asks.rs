//! What a call of an app of an area asks for beside its writes: keys of the area
//! say each, the [requests](super::requests) to the web and the
//! [mails](super::mails) to daemons apart from the [rest](super::timers).

use super::mails::{Mails, Numbering};
use super::requests::{Inquiry, MOST, Requests};
use super::timers::{Timer, Timers};
use crate::across::Deadline;
use crate::command::app::AppName;
use crate::command::install::Daemons;
use crate::command::outcall::mail::Mail;
use crate::command::outcall::{OutcallId, Outcalled, Sent, Unanswered};
use crate::command::txn::WriteBatch;
use crate::error::Result;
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

    /// `writes`, and what the call which makes them `asked` for, applied at `at` on
    /// the shard's clock `now`, each under a key that is not `held`: one that
    /// came from another shard with the area may have the name that this one is
    /// to get. A mail to a daemon that is none of `daemons` is refused.
    ///
    /// # Errors
    ///
    /// When `held` cannot tell. The inner error is [`Abort::Full`] when one is
    /// too long to write down.
    pub(crate) fn note<E>(
        self,
        mut writes: WriteBatch,
        ((at, now), asked): ((Version, Deadline), Vec<Sent>),
        (daemons, mut held): (
            &Daemons,
            impl FnMut(&[u8]) -> std::result::Result<Option<Vec<u8>>, E>,
        ),
    ) -> std::result::Result<std::result::Result<WriteBatch, Abort>, E> {
        let is_refused = |mail: &Mail| mail.addressee(daemons).is_none();
        let mails = asked.iter().filter_map(|sent| sent.outcall().mail());
        let taken: Vec<_> = mails.filter(|mail| !is_refused(mail)).collect();
        let mut numbering = Numbering::of(self.0, &taken, &mut held)?;
        let mut index = 0_u32;
        for sent in asked {
            let mail = sent.outcall().mail();
            let whose = mail.map(is_refused);
            let sent = match whose {
                Some(false) => numbering.number(sent, ((at, index), now)),
                Some(true) | None => sent,
            };
            let (mut id, mut key) = self.place(&sent, (at, index), now);
            while held(&key)?.is_some() {
                index = index.saturating_add(1);
                (id, key) = self.place(&sent, (at, index), now);
            }
            index = index.saturating_add(1);
            let noted = match whose {
                Some(true) => refusing(sent, id).map(|value| writes.put(key, value)),
                Some(false) => Mails::of(self.0).post(writes, (key, id), sent),
                None => {
                    let mut value = Vec::new();
                    sent.encode(&mut value).map(|()| writes.put(key, value))
                }
            };
            let Ok(noted) = noted else {
                return Ok(Err(Abort::Full));
            };
            writes = noted;
        }
        Ok(Ok(numbering.noted(writes)))
    }

    /// The name of `sent`, asked for at `at` on the shard's clock `now`, and
    /// the key it is kept under.
    fn place(
        self,
        sent: &Sent,
        (at, index): (Version, u32),
        now: Deadline,
    ) -> (OutcallId, Vec<u8>) {
        let id = OutcallId::new(at, index);
        let outcall = sent.outcall();
        let key = if outcall.request().is_some() {
            Requests::of(self.0).key(now, id)
        } else {
            let kept = || Some(outcall.mail()?.posted()?.given_up());
            Timers::of(self.0).key(outcall.due().or_else(kept).unwrap_or(now), id)
        };
        (id, key)
    }
}

/// What has the shard tell the handler of `sent`, the mail `id`, that no
/// daemon takes it.
fn refusing(sent: Sent, id: OutcallId) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    sent.emptied().encode(&mut value)?;
    Outcalled::new(id, Err(Unanswered::Refused)).encode(&mut value)?;
    Ok(value)
}
