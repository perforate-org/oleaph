//! The mails that the apps of an area sent daemons, which keys of the area say.
//!
//! Each has two: what it asks lies by the daemon and the mail's number, where
//! the daemon reads it and nothing else of the area, and a timer lies by the
//! moment that its shard gives it up at. Whoever the shard takes from what came
//! of the mail, that removes both, and puts a timer that calls the handler with
//! it at once. One given up calls the handler with that nobody knows.
//!
//! ```text
//! app.mails/<daemon> | 0 | mail, 24 bytes    outcall, 12 bytes | dispatch
//! app.mailed/<daemon>                        the last mail to it, 24 bytes
//! ```
//!
//! An area that goes to another shard takes them along, and goes on with their
//! numbers. So the daemon's mailbox knows each mail for the one it had before,
//! whichever shard shows it.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_codec::Reader;
use oleaph_cow::Id as _;

use crate::across::Deadline;
use crate::command::call::Call;
use crate::command::install::DaemonName;
use crate::command::outcall::mail::{Dispatch, Mail, MailId};
use crate::command::outcall::{OutcallId, Sent};
use crate::command::txn::WriteBatch;
use crate::error::Result;
use crate::group;
use crate::span::{End, Prefix, Span};
use crate::version::Version;

/// A mail to a daemon that an app of an area awaits the answer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posting {
    id: OutcallId,
    dispatch: Dispatch,
}

impl Posting {
    /// Those to `daemon` past `after`, or all, by their keys as an area knows
    /// them.
    #[must_use]
    pub fn span(daemon: &DaemonName, after: Option<MailId>) -> Option<Span> {
        let all = addressed(daemon);
        let end = End::past_prefix(&all);
        // A key right after the one of a mail is none of another's.
        let first = after.map(|after| [named(daemon, after).as_slice(), &[0]].concat());
        Span::new(first.unwrap_or(all), end)
    }

    /// The daemon that alone the mails are for that `own` holds, a span of an
    /// area's keys as it knows them; `None` when it holds any other key.
    #[must_use]
    pub fn reader(own: &Span) -> Option<DaemonName> {
        let named = own.start().strip_prefix(group::MAILS)?;
        let name = named.split(|byte| *byte == 0).next()?;
        let daemon = std::str::from_utf8(name).ok()?.parse().ok()?;
        let whole = Self::span(&daemon, None)?;
        let is_its = whole.holds(Bound::Included(own.start()), own.end().bound());
        is_its.then_some(daemon)
    }

    /// The one that `value` says, of a key of [`Posting::span`]: `None` where it
    /// is garbled, as no shard writes it.
    #[must_use]
    pub fn read(value: &[u8]) -> Option<Self> {
        let (id, shown) = value.split_first_chunk::<{ OutcallId::LEN }>()?;
        let mut reader = Reader::new(shown);
        let dispatch = Dispatch::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        let id = OutcallId::of(id)?;
        Some(Self { id, dispatch })
    }

    /// Which mail it is.
    #[must_use]
    pub const fn mail(&self) -> MailId {
        self.dispatch.posted().id()
    }

    /// The outcall that it is, whose name its shard made.
    pub(super) const fn outcall(&self) -> OutcallId {
        self.id
    }

    /// Until when its shard waits for what came of it.
    pub(super) fn given_up(&self) -> Deadline {
        self.dispatch.posted().given_up()
    }

    /// It, as the daemon is shown it.
    #[must_use]
    pub fn into_dispatch(self) -> Dispatch {
        self.dispatch
    }
}

/// What the keys of the mails to `daemon` begin with, as an area knows them.
fn addressed(daemon: &DaemonName) -> Vec<u8> {
    [group::MAILS, daemon.to_string().as_bytes(), &[0]].concat()
}

/// The key of the mail `id` to `daemon`, as an area knows it.
fn named(daemon: &DaemonName, id: MailId) -> Vec<u8> {
    [addressed(daemon).as_slice(), id.key().as_ref()].concat()
}

/// The mails that the apps of an area await answers to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mails<'a>(&'a Prefix);

impl<'a> Mails<'a> {
    /// Those of `area`.
    pub(crate) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// The key of the mail `id` to `daemon`.
    pub(crate) fn key(self, daemon: &DaemonName, id: MailId) -> Vec<u8> {
        self.0.key(&named(daemon, id))
    }

    /// The key of `mail`, if a shard keeps it.
    pub(super) fn kept(self, mail: &Mail) -> Option<Vec<u8>> {
        mail.placed(|daemon, id| self.key(daemon, id))
    }

    /// `writes`, which also has the shard keep `sent`, a numbered mail that is
    /// the outcall `id`, and give it up by the timer under `key`.
    ///
    /// # Errors
    ///
    /// When it is too long to write down.
    pub(super) fn post(
        self,
        writes: WriteBatch,
        (key, id): (Vec<u8>, OutcallId),
        sent: Sent,
    ) -> Result<WriteBatch> {
        let home = Call::handling(&sent).home();
        let shown = sent.outcall().mail().and_then(|mail| {
            let shown = mail.shown(home)?;
            Some((self.kept(mail)?, shown))
        });
        let writes = match shown {
            Some((at, shown)) => writes.put(at, [id.key().as_ref(), &shown].concat()),
            None => writes,
        };
        let mut value = Vec::new();
        sent.emptied().encode(&mut value)?;
        Ok(writes.put(key, value))
    }
}

/// How the mails of a call are numbered, each after the last to its daemon.
#[derive(Debug)]
pub(super) struct Numbering<'a> {
    area: &'a Prefix,
    last: BTreeMap<DaemonName, Option<MailId>>,
}

impl<'a> Numbering<'a> {
    /// That of `mails`, which a call of an app of `area` sends: each daemon's go
    /// on after the one that `held` says a key holds.
    ///
    /// # Errors
    ///
    /// When `held` cannot tell.
    pub(super) fn of<E>(
        area: &'a Prefix,
        mails: &[&Mail],
        held: &mut impl FnMut(&[u8]) -> std::result::Result<Option<Vec<u8>>, E>,
    ) -> std::result::Result<Self, E> {
        let last = Mail::addressees(mails).into_iter().map(|daemon| {
            let last = held(&area.key(&mailed(daemon)))?;
            Ok((daemon.clone(), last.and_then(|last| MailId::of(&last))))
        });
        let last = last.collect::<std::result::Result<_, E>>()?;
        Ok(Self { area, last })
    }

    /// `sent`, one of those mails, asked for at `at` as the outcall of that
    /// index, on the shard's clock `now`.
    pub(super) fn number(&mut self, sent: Sent, (at, now): ((Version, u32), Deadline)) -> Sent {
        // No area of any shard has the same, so that no line has its name.
        let home = self.area.key(&Call::handling(&sent).home());
        let last = &mut self.last;
        sent.stamped((&home, at, now), |to| last.entry(to.clone()).or_default())
    }

    /// `writes`, which also notes the last mail to each daemon.
    pub(super) fn noted(self, writes: WriteBatch) -> WriteBatch {
        let area = self.area;
        let last = self.last.into_iter();
        let last = last.filter_map(|(daemon, last)| Some((daemon, last?)));
        last.fold(writes, |writes, (daemon, last)| {
            writes.put(area.key(&mailed(&daemon)), last.key().as_ref())
        })
    }
}

/// The key that says which mail to `daemon` was the last, as an area knows it.
fn mailed(daemon: &DaemonName) -> Vec<u8> {
    [group::MAILED, daemon.to_string().as_bytes()].concat()
}
