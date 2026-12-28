//! What the apps of a shard sent, until each was told what came of it.
//!
//! Mails to daemons are numbered as they are put here (`specs/mailbox`): 1,
//! 2, 3 and so on for each daemon, in a [`Line`] that begins with the first
//! of them. A half that splits off takes the mails of its keys along, with
//! the numbers they have, and begins a line of its own with the next.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};

use self::awaited::{Awaited, Load};
use crate::across::Deadline;
use crate::command::call::Call;
use crate::command::install::DaemonName;
use crate::command::outcall::mail::{Line, MailId, Posted};
use crate::command::outcall::{Outcall, OutcallId, Sent};
use crate::outcome::Abort;
use crate::span::Span;
use crate::version::Version;

mod awaited;

/// How many mails to daemons a shard keeps before it takes no more.
const MOST_MAILS: usize = 10_000;

/// How many bytes of them it keeps before it takes no more.
const MOST_BYTES: usize = 64 << 20;

/// How many daemons a shard's apps may send mails to.
const MOST_DAEMONS: usize = 10_000;

/// The outcalls that await answers, in the order they were asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Outbox {
    awaited: Awaited,
    /// The daemons that were sent mails from keys that are here, with the
    /// last one numbered here.
    daemons: BTreeMap<DaemonName, Option<MailId>>,
}

impl Outbox {
    /// Whether there is room for what `outcalls` holds of mails.
    ///
    /// # Errors
    ///
    /// [`Abort::Overposted`] when there is not.
    pub(crate) fn admits<'sent>(
        &self,
        outcalls: impl IntoIterator<Item = &'sent Outcall>,
    ) -> Result<(), Abort> {
        let (mut new, mut daemons) = (Load::default(), BTreeSet::new());
        for (outcall, mail) in outcalls
            .into_iter()
            .filter_map(|outcall| Some((outcall, outcall.mail()?)))
        {
            new = new.with(Load::of(outcall));
            if !self.daemons.contains_key(mail.daemon()) {
                let _new = daemons.insert(mail.daemon());
            }
        }
        let most = Load::new(MOST_MAILS, MOST_BYTES);
        let daemons = self.daemons.len().saturating_add(daemons.len());
        if new.is_empty()
            || (self.awaited.load().with(new).is_within(most) && daemons <= MOST_DAEMONS)
        {
            Ok(())
        } else {
            Err(Abort::Overposted)
        }
    }

    /// Keeps the outcalls that a call applied at `at` on the shard's clock
    /// `now` `asked` for, each stamped with the key beside
    /// it: one the shard holds.
    pub(crate) fn put(
        &mut self,
        (at, now): (Version, Deadline),
        asked: impl IntoIterator<Item = (Vec<u8>, Sent)>,
    ) {
        for (index, (home, sent)) in (0_u32..).zip(asked) {
            let id = (at, index);
            let sent = sent.stamped(&home, id, now);
            let new = || Line::from(&home, id, now);
            let sent =
                sent.numbered(|mail| Posted::new(self.next(mail.daemon(), new), mail.until(now)));
            self.awaited.insert(OutcallId::new(at, index), sent);
        }
    }

    /// Numbers the next mail to `daemon`, in the line `new` if it is the
    /// first.
    fn next(&mut self, daemon: &DaemonName, new: impl FnOnce() -> Line) -> MailId {
        let last = self.daemons.entry(daemon.clone()).or_default();
        let next = last.map_or_else(|| MailId::new(new(), 1), MailId::next);
        *last = Some(next);
        next
    }

    /// Awaits no answer to `id` any more.
    pub(crate) fn forget(&mut self, id: OutcallId) {
        let _awaited = self.awaited.remove(id);
    }

    /// The outcall `id`, if it awaits an answer.
    pub(crate) fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.awaited.get(id)
    }

    /// The outcall that is the mail `id`, if it awaits an answer.
    pub(crate) fn mail(&self, id: MailId) -> Option<OutcallId> {
        self.awaited.mail(id)
    }

    /// Everything that awaits an answer, in the order it was asked for.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.awaited.iter()
    }

    /// The daemons whose mailboxes may hold something of the shard's apps.
    pub(crate) fn daemons(&self) -> impl Iterator<Item = &DaemonName> {
        self.daemons.keys()
    }

    /// Whether the first key of the handler of any is in `span`.
    pub(crate) fn is_from(&self, span: &Span) -> bool {
        let mut awaited = self.awaited.iter();
        awaited.any(|(_, sent)| span.contains(&Call::awaited_at(sent)))
    }

    /// What the half of a split from `at` on keeps, which this one then does
    /// not: the outcalls whose handlers' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let leaves = |sent: &Sent| Call::awaited_at(sent).as_slice() >= at;
        let moved = self.awaited.split_off(leaves);
        let daemons = self.daemons.keys();
        Self {
            awaited: moved,
            daemons: daemons.map(|daemon| (daemon.clone(), None)).collect(),
        }
    }

    /// Takes over what `other` keeps, of a shard whose keys came here at
    /// `at`, in its order. Mails keep their numbers, and further ones are
    /// numbered here as before.
    pub(crate) fn join(&mut self, other: &Self, at: Version) {
        // No call ran at `at`, so no outcall here has one of these ids.
        for (index, (_, sent)) in (0_u32..).zip(other.awaited.iter()) {
            self.awaited.insert(OutcallId::new(at, index), sent.clone());
        }
        for daemon in other.daemons.keys() {
            let _last = self.daemons.entry(daemon.clone()).or_default();
        }
    }

    /// Appends `count u32 | (id | sent)* | count u32 | (daemon | 0)*`, or
    /// `daemon | 1 | line [16] | number u64` for one that was sent mails
    /// here, all in order.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.awaited.len())?;
        for (id, sent) in self.awaited.iter() {
            id.encode(out);
            sent.encode(out).map_err(io::Error::other)?;
        }
        put_count(out, self.daemons.len())?;
        for (daemon, last) in &self.daemons {
            daemon.encode(out).map_err(io::Error::other)?;
            match last {
                None => out.push(NONE),
                Some(last) => {
                    out.push(SOME);
                    last.encode(out);
                }
            }
        }
        Ok(())
    }

    /// Reads what [`Outbox::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when anything is out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut awaited = Awaited::default();
        let mut newest: Option<OutcallId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = OutcallId::decode(reader)?;
            if newest.replace(id).is_some_and(|before| before >= id) {
                return Err(DecodeError::Invalid);
            }
            awaited.insert(id, Sent::decode(reader)?);
        }
        let mut daemons = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let daemon = DaemonName::decode(reader)?;
            let last = match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(MailId::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            let last_name = daemons.last_key_value().map(|(name, _)| name);
            if last_name.is_some_and(|before| *before >= daemon) {
                return Err(DecodeError::Invalid);
            }
            let _new = daemons.insert(daemon, last);
        }
        Ok(Self { awaited, daemons })
    }
}

/// Appends `count` as a `u32`.
fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

/// The tag of a daemon that was sent no mail here.
const NONE: u8 = 0;
/// The tag of one that was.
const SOME: u8 = 1;

#[cfg(test)]
mod tests;
