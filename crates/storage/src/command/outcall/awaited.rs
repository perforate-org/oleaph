//! The outcalls that await answers.

use oleaph_cow::Sharing;

use crate::command::outcall::mail::{Mail, MailId};
use crate::command::outcall::{OutcallId, Sent};

/// How many mails to daemons a shard keeps before it takes no more.
pub(crate) const MOST_MAILS: usize = 10_000;

/// How many bytes of them it keeps before it takes no more.
pub(crate) const MOST_BYTES: usize = 64 << 20;

/// Outcalls in the order they were asked for, and the mails among them by
/// their numbers. A copy of the shard shares them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Awaited {
    sent: Sharing<OutcallId, Sent>,
    /// Where each mail is, which keeps its number wherever it goes.
    mails: Sharing<MailId, OutcallId>,
    load: Load,
}

/// How many mails there are, and how many bytes their requests hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Load {
    mails: usize,
    bytes: usize,
}

impl Load {
    /// What `mail` adds to it.
    fn of(mail: &Mail) -> Self {
        let bytes = mail.size();
        Self { mails: 1, bytes }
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
}

/// The number of `sent`, if it is a mail.
fn number(sent: &Sent) -> Option<MailId> {
    Some(sent.outcall().mail()?.posted()?.id())
}

impl Awaited {
    pub(crate) const fn len(&self) -> usize {
        self.sent.len()
    }

    /// Whether there is room for `mails` too.
    pub(crate) fn has_room(&self, mails: &[&Mail]) -> bool {
        let new = mails.iter().map(|mail| Load::of(mail));
        let load = new.fold(self.load, Load::with);
        load.mails <= MOST_MAILS && load.bytes <= MOST_BYTES
    }

    pub(crate) fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.sent.get(&id)
    }

    /// Where the mail `id` is, if it is one of them.
    pub(crate) fn mail(&self, id: MailId) -> Option<OutcallId> {
        self.mails.get(&id).copied()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.sent.iter()
    }

    pub(crate) fn insert(&mut self, id: OutcallId, sent: Sent) {
        let load = sent.outcall().mail().map(Load::of);
        self.load = self.load.with(load.unwrap_or_default());
        if let Some(mail) = number(&sent) {
            let _new = self.mails.insert(&mail, id);
        }
        let _new = self.sent.insert(&id, sent);
    }

    pub(crate) fn remove(&mut self, id: OutcallId) -> Option<Sent> {
        let sent = self.sent.remove(&id)?;
        let load = sent.outcall().mail().map(Load::of);
        self.load = self.load.without(load.unwrap_or_default());
        if let Some(mail) = number(&sent) {
            let _place = self.mails.remove(&mail);
        }
        Some(sent)
    }

    /// Takes out those that `leaves` says.
    pub(crate) fn split_off(&mut self, leaves: impl Fn(&Sent) -> bool) -> Self {
        let left = self.iter().filter(|(_, sent)| leaves(sent));
        let left: Vec<OutcallId> = left.map(|(id, _)| id).collect();
        let taken = left.into_iter().map(|id| Some((id, self.remove(id)?)));
        taken.flatten().collect()
    }
}

impl FromIterator<(OutcallId, Sent)> for Awaited {
    fn from_iter<T: IntoIterator<Item = (OutcallId, Sent)>>(iter: T) -> Self {
        let mut awaited = Self::default();
        for (id, sent) in iter {
            awaited.insert(id, sent);
        }
        awaited
    }
}
