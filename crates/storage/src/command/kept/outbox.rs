//! What the apps of a shard sent, until each was told what came of it.
//!
//! Mails to daemons are numbered as they are put here (`specs/mailbox`): 1,
//! 2, 3 and so on for each daemon, in a [`Line`] that begins with the first
//! of them. A half that splits off takes the mails of its keys along, with
//! the numbers they have, and begins a line of its own with the next.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::Sharing;

use crate::across::Deadline;
use crate::command::call::Call;
use crate::command::outcall::caller::DaemonName;
use crate::command::outcall::mail::{Line, MailId, Posted};
use crate::command::outcall::{Outcall, OutcallId, Sent};
use crate::outcome::Abort;
use crate::span::Span;
use crate::version::Version;

/// How much of mails to daemons a shard keeps before it takes no more.
const MOST: Load = Load {
    mails: 10_000,
    bytes: 64 << 20,
};

/// How many daemons a shard's apps may send mails to.
const MOST_DAEMONS: usize = 10_000;

/// The outcalls that await answers, in the order they were asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Outbox {
    /// A copy of the shard shares them.
    awaited: Sharing<OutcallId, Sent>,
    /// The daemons that were sent mails from keys that are here, with the
    /// last one numbered here.
    daemons: BTreeMap<DaemonName, Option<MailId>>,
    /// How much of what is awaited is mails.
    load: Load,
}

/// How many mails there are, and how many bytes their requests hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Load {
    mails: usize,
    bytes: usize,
}

impl Load {
    /// What `outcall` adds to it: nothing unless it is a mail.
    fn of(outcall: &Outcall) -> Self {
        outcall.mail().map_or_else(Self::default, |mail| Self {
            mails: 1,
            bytes: mail.request().body().len(),
        })
    }

    const fn with(self, other: Self) -> Self {
        Self {
            mails: self.mails.saturating_add(other.mails),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }

    const fn without(self, other: Self) -> Self {
        Self {
            mails: self.mails.saturating_sub(other.mails),
            bytes: self.bytes.saturating_sub(other.bytes),
        }
    }

    const fn is_within(self, most: Self) -> bool {
        self.mails <= most.mails && self.bytes <= most.bytes
    }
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
        let daemons = self.daemons.len().saturating_add(daemons.len());
        if new.mails == 0 || (self.load.with(new).is_within(MOST) && daemons <= MOST_DAEMONS) {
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
            let sent = sent.numbered(|mail| Posted::new(self.next(mail.daemon(), new), now));
            self.load = self.load.with(Load::of(sent.outcall()));
            let _new = self.awaited.insert(&OutcallId::new(at, index), sent);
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
        let load = self.get(id).map(|sent| Load::of(sent.outcall()));
        self.load = self.load.without(load.unwrap_or_default());
        let _awaited = self.awaited.remove(&id);
    }

    /// The outcall `id`, if it awaits an answer.
    pub(crate) fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.awaited.get(&id)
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
        awaited.any(|(_, sent)| span.contains(&home(sent)))
    }

    /// What the half of a split from `at` on keeps, which this one then does
    /// not: the outcalls whose handlers' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let leaves = |_, sent: &Sent| home(sent).as_slice() >= at;
        let moved: Sharing<_, _> = self.awaited.take(leaves).into_iter().collect();
        let load = load(&moved);
        self.load = self.load.without(load);
        let daemons = self.daemons.keys();
        Self {
            awaited: moved,
            daemons: daemons.map(|daemon| (daemon.clone(), None)).collect(),
            load,
        }
    }

    /// Takes over what `other` keeps, of a shard whose keys came here at
    /// `at`, in its order. Mails keep their numbers, and further ones are
    /// numbered here as before.
    pub(crate) fn join(&mut self, other: &Self, at: Version) {
        // No call ran at `at`, so no outcall here has one of these ids.
        let sent = (0_u32..).zip(other.awaited.iter());
        self.awaited
            .extend(sent.map(|(index, (_, sent))| (OutcallId::new(at, index), sent.clone())));
        for daemon in other.daemons.keys() {
            let _last = self.daemons.entry(daemon.clone()).or_default();
        }
        self.load = self.load.with(other.load);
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
        let mut awaited = Sharing::default();
        let mut newest: Option<OutcallId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = OutcallId::decode(reader)?;
            if newest.replace(id).is_some_and(|before| before >= id) {
                return Err(DecodeError::Invalid);
            }
            let _new = awaited.insert(&id, Sent::decode(reader)?);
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
        let load = load(&awaited);
        Ok(Self {
            awaited,
            daemons,
            load,
        })
    }
}

/// The first key of the handler that takes the answer to `sent`.
fn home(sent: &Sent) -> Vec<u8> {
    Call::handling(sent).home()
}

/// How much of `awaited` is mails.
fn load(awaited: &Sharing<OutcallId, Sent>) -> Load {
    let loads = awaited.iter().map(|(_, sent)| Load::of(sent.outcall()));
    loads.fold(Load::default(), Load::with)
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
