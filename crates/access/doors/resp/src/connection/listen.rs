//! What a connection listens on, and what it hears there.

use std::collections::BTreeSet;

use oleaph_doors::listening::{Ears, Heard, Inbox};

use super::EACH;
use super::hub::{Hub, Said};
use crate::command::Listened;
use crate::reply::Reply;

/// The channels and patterns a connection listens on, and its inbox once
/// it listened on any.
#[derive(Debug, Default)]
pub(super) struct Listens {
    heard: Option<(Inbox<Said>, Ears<Said>)>,
    channels: BTreeSet<Vec<u8>>,
    patterns: BTreeSet<Vec<u8>>,
}

impl Listens {
    /// How many channels and patterns it listens on.
    pub(super) fn count(&self) -> usize {
        self.channels.len().saturating_add(self.patterns.len())
    }

    /// Can hear from now on: where.
    pub(super) fn open(&mut self) -> &Inbox<Said> {
        &self.heard.get_or_insert_with(Ears::new).0
    }

    /// Where it hears, if it can.
    pub(super) fn inbox(&self) -> Option<&Inbox<Said>> {
        self.heard.as_ref().map(|(inbox, _)| inbox)
    }

    /// About how many bytes the names of what it listens on hold.
    pub(super) fn weight(&self) -> usize {
        let names = self.channels.iter().chain(&self.patterns);
        names.fold(0, |weight, name| {
            weight.saturating_add(name.len()).saturating_add(EACH)
        })
    }

    /// Listens on `names`, as connection `id` of `hub`: a reply for each,
    /// with how many it then listens on.
    pub(super) fn subscribe(
        &mut self,
        (hub, id): (&Hub, u64),
        listened: Listened,
        names: Vec<Vec<u8>>,
    ) -> Reply {
        let inbox = self.open().clone();
        let mut replies = Vec::with_capacity(names.len());
        for name in names {
            let held = match listened {
                Listened::Channel => &mut self.channels,
                Listened::Pattern => &mut self.patterns,
            };
            if !held.contains(&name) {
                hub.listen(id, listened, &name, &inbox);
                let _new = held.insert(name.clone());
            }
            replies.push(told(subscribed(listened), Reply::Bulk(name), self.count()));
        }
        Reply::Several(replies)
    }

    /// Stops listening on `names`, or on every one of their kind if none
    /// is named: a reply for each.
    pub(super) fn unsubscribe(
        &mut self,
        (hub, id): (&Hub, u64),
        listened: Listened,
        names: Vec<Vec<u8>>,
    ) -> Reply {
        let names = if names.is_empty() {
            match listened {
                Listened::Channel => self.channels.iter().cloned().collect(),
                Listened::Pattern => self.patterns.iter().cloned().collect(),
            }
        } else {
            names
        };
        let word = unsubscribed(listened);
        if names.is_empty() {
            return told(word, Reply::Nil, self.count());
        }
        let mut replies = Vec::with_capacity(names.len());
        for name in names {
            let held = match listened {
                Listened::Channel => &mut self.channels,
                Listened::Pattern => &mut self.patterns,
            };
            if held.remove(&name) {
                hub.ignore(id, listened, &name);
            }
            replies.push(told(word, Reply::Bulk(name), self.count()));
        }
        Reply::Several(replies)
    }

    /// Stops listening on anything, as connection `id` of `hub`.
    pub(super) fn quiet(&mut self, hub: &Hub, id: u64) {
        if self.heard.take().is_some() {
            hub.forget(id);
        }
        self.channels.clear();
        self.patterns.clear();
    }

    /// The next thing heard, once there is one: never, while it listens
    /// on nothing. None when it fell too far behind, and should close.
    pub(super) async fn heard(&mut self) -> Option<Reply> {
        match &mut self.heard {
            Some((_, ears)) => pushed(ears.next().await),
            None => std::future::pending().await,
        }
    }

    /// The next thing heard, if one waits: `Ok(None)` if none does, and
    /// [`Behind`] when it fell too far behind.
    pub(super) fn ready(&mut self) -> Result<Option<Reply>, Behind> {
        let Some((_, ears)) = &mut self.heard else {
            return Ok(None);
        };
        ears.ready()
            .map_or(Ok(None), |heard| pushed(heard).map(Some).ok_or(Behind))
    }
}

/// A connection fell too far behind what it heard, and is cut off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Behind;

/// What a connection that heard `heard` is sent: none when it was cut.
fn pushed(heard: Heard<Said>) -> Option<Reply> {
    match heard {
        Heard::Message(Said::Message { channel, message }) => Some(Reply::Push(vec![
            Reply::text("message"),
            Reply::Bulk(channel.to_vec()),
            Reply::Bulk(message.to_vec()),
        ])),
        Heard::Message(Said::Matched {
            pattern,
            channel,
            message,
        }) => Some(Reply::Push(vec![
            Reply::text("pmessage"),
            Reply::Bulk(pattern.to_vec()),
            Reply::Bulk(channel.to_vec()),
            Reply::Bulk(message.to_vec()),
        ])),
        Heard::Message(Said::Stale(name)) => Some(Reply::Push(vec![
            Reply::text("invalidate"),
            Reply::Array(vec![Reply::Bulk(name.to_vec())]),
        ])),
        Heard::Cut => None,
    }
}

/// How a change of what it listens on is told: `word`, the channel or
/// pattern, and how many it listens on now.
fn told(word: &'static str, name: Reply, count: usize) -> Reply {
    Reply::Push(vec![Reply::text(word), name, Reply::count(count)])
}

const fn subscribed(listened: Listened) -> &'static str {
    match listened {
        Listened::Channel => "subscribe",
        Listened::Pattern => "psubscribe",
    }
}

const fn unsubscribed(listened: Listened) -> &'static str {
    match listened {
        Listened::Channel => "unsubscribe",
        Listened::Pattern => "punsubscribe",
    }
}
