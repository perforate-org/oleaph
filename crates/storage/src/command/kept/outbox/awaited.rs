//! The outcalls that await answers.

use oleaph_cow::Sharing;

use crate::command::outcall::mail::MailId;
use crate::command::outcall::{Outcall, OutcallId, Sent};

/// Outcalls in the order they were asked for, and the mails among them by
/// their numbers. A copy of the shard shares them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Awaited {
    sent: Sharing<OutcallId, Sent>,
    /// Where each mail is, which keeps its number wherever it goes.
    mails: Sharing<MailId, OutcallId>,
    load: Load,
}

/// How many mails there are, and how many bytes their requests hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Load {
    mails: usize,
    bytes: usize,
}

impl Load {
    pub(super) const fn new(mails: usize, bytes: usize) -> Self {
        Self { mails, bytes }
    }

    /// What `outcall` adds to it: nothing unless it is a mail.
    pub(super) fn of(outcall: &Outcall) -> Self {
        let mail = outcall.mail();
        mail.map_or_else(Self::default, |mail| Self::new(1, mail.size()))
    }

    pub(super) const fn with(self, other: Self) -> Self {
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

    pub(super) const fn is_within(self, most: Self) -> bool {
        self.mails <= most.mails && self.bytes <= most.bytes
    }

    /// Whether it holds no mail.
    pub(super) const fn is_empty(self) -> bool {
        self.mails == 0
    }
}

/// The number of `sent`, if it is a mail.
fn number(sent: &Sent) -> Option<MailId> {
    Some(sent.outcall().mail()?.posted()?.id())
}

impl Awaited {
    pub(super) const fn len(&self) -> usize {
        self.sent.len()
    }

    /// How much of it is mails.
    pub(super) const fn load(&self) -> Load {
        self.load
    }

    pub(super) fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.sent.get(&id)
    }

    /// Where the mail `id` is, if it is one of them.
    pub(super) fn mail(&self, id: MailId) -> Option<OutcallId> {
        self.mails.get(&id).copied()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.sent.iter()
    }

    pub(super) fn insert(&mut self, id: OutcallId, sent: Sent) {
        self.load = self.load.with(Load::of(sent.outcall()));
        if let Some(mail) = number(&sent) {
            let _new = self.mails.insert(&mail, id);
        }
        let _new = self.sent.insert(&id, sent);
    }

    pub(super) fn remove(&mut self, id: OutcallId) -> Option<Sent> {
        let sent = self.sent.remove(&id)?;
        self.load = self.load.without(Load::of(sent.outcall()));
        if let Some(mail) = number(&sent) {
            let _place = self.mails.remove(&mail);
        }
        Some(sent)
    }

    /// Takes out those that `leaves` says.
    pub(super) fn split_off(&mut self, leaves: impl Fn(&Sent) -> bool) -> Self {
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
