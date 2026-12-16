//! Who listens on which channel, for a server: `PUBLISH` hands a message
//! to each connection that listens on its channel, or on a pattern that
//! matches it, and keeps none. A message reaches those who listen when it
//! is published, at most once: one that comes while none listens is gone.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::command::Listened;
use crate::pattern::Pattern;

/// The most bytes of messages a connection may have waiting to be sent:
/// past them, it is cut off, so that no one who reads slowly holds up
/// those who publish. Redis's hard limit for listeners.
pub(super) const MOST_WAITING: usize = 32 << 20;

/// What a connection hears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Heard {
    /// A message on a channel it listens on.
    Message {
        /// The channel.
        channel: Arc<[u8]>,
        /// The message.
        message: Arc<[u8]>,
    },
    /// A message on a channel that a pattern it listens on matches.
    Matched {
        /// The pattern.
        pattern: Arc<[u8]>,
        /// The channel.
        channel: Arc<[u8]>,
        /// The message.
        message: Arc<[u8]>,
    },
    /// It fell too far behind, and hears no more.
    Cut,
}

impl Heard {
    /// How many bytes it holds, as a connection's limit counts them.
    fn size(&self) -> usize {
        match self {
            Self::Message { channel, message } => channel.len().saturating_add(message.len()),
            Self::Matched {
                pattern,
                channel,
                message,
            } => pattern
                .len()
                .saturating_add(channel.len())
                .saturating_add(message.len()),
            Self::Cut => 0,
        }
    }
}

/// Where a connection hears what is published, as the hub hands it on.
#[derive(Debug, Clone)]
pub(super) struct Inbox {
    sender: mpsc::UnboundedSender<Heard>,
    waiting: Arc<AtomicUsize>,
}

/// Whether a message went into an inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// It did, and waits to be heard.
    Waits,
    /// The inbox is cut off, or its connection gone: the hub forgets it.
    Gone,
}

impl Inbox {
    /// Hands `heard` on, or cuts the inbox off when its connection is too
    /// far behind.
    fn hand(&self, heard: Heard) -> Handed {
        let size = heard.size();
        let before = self.waiting.fetch_add(size, Ordering::Relaxed);
        let sent = if before.saturating_add(size) > MOST_WAITING {
            self.sender.send(Heard::Cut).ok().and(None)
        } else {
            self.sender.send(heard).ok()
        };
        sent.map_or(Handed::Gone, |()| Handed::Waits)
    }
}

/// A connection's end of its inbox: what it heard, in the order it was
/// published.
#[derive(Debug)]
pub(super) struct Ears {
    receiver: mpsc::UnboundedReceiver<Heard>,
    waiting: Arc<AtomicUsize>,
}

impl Ears {
    /// An inbox and the ears that hear what goes into it.
    pub(super) fn new() -> (Inbox, Self) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let inbox = Inbox {
            sender,
            waiting: Arc::clone(&waiting),
        };
        (inbox, Self { receiver, waiting })
    }

    /// The next thing heard, once there is one.
    pub(super) async fn next(&mut self) -> Heard {
        let heard = self.receiver.recv().await.unwrap_or(Heard::Cut);
        self.taken(&heard);
        heard
    }

    /// The next thing heard, if one waits.
    pub(super) fn ready(&mut self) -> Option<Heard> {
        let heard = self.receiver.try_recv().ok()?;
        self.taken(&heard);
        Some(heard)
    }

    fn taken(&self, heard: &Heard) {
        let _before = self.waiting.fetch_sub(heard.size(), Ordering::Relaxed);
    }
}

/// Who listens on what, for a server.
#[derive(Debug, Default)]
pub(super) struct Hub {
    listeners: Mutex<Listeners>,
}

/// Each connection that listens, by its id, on each channel and pattern.
#[derive(Debug, Default)]
struct Listeners {
    channels: HashMap<Arc<[u8]>, BTreeMap<u64, Inbox>>,
    patterns: BTreeMap<Arc<[u8]>, Listening>,
}

/// The connections that listen on a pattern, and the pattern read.
#[derive(Debug)]
struct Listening {
    pattern: Pattern,
    inboxes: BTreeMap<u64, Inbox>,
}

impl Hub {
    /// Has connection `id` hear on `inbox` what is published on `name`,
    /// a channel or a pattern as `listened` says.
    pub(super) fn listen(&self, id: u64, listened: Listened, name: &[u8], inbox: &Inbox) {
        let mut listeners = self.listeners.lock();
        let inboxes = match listened {
            Listened::Channel => listeners.channels.entry(Arc::from(name)).or_default(),
            Listened::Pattern => {
                &mut listeners
                    .patterns
                    .entry(Arc::from(name))
                    .or_insert_with(|| Listening {
                        pattern: Pattern::new(name),
                        inboxes: BTreeMap::new(),
                    })
                    .inboxes
            }
        };
        let _before = inboxes.insert(id, inbox.clone());
    }

    /// Has connection `id` no longer hear what is published on `name`.
    pub(super) fn ignore(&self, id: u64, listened: Listened, name: &[u8]) {
        let mut listeners = self.listeners.lock();
        match listened {
            Listened::Channel => {
                let emptied = listeners.channels.get_mut(name).is_some_and(|inboxes| {
                    let _gone = inboxes.remove(&id);
                    inboxes.is_empty()
                });
                if emptied {
                    let _gone = listeners.channels.remove(name);
                }
            }
            Listened::Pattern => {
                let emptied = listeners.patterns.get_mut(name).is_some_and(|listening| {
                    let _gone = listening.inboxes.remove(&id);
                    listening.inboxes.is_empty()
                });
                if emptied {
                    let _gone = listeners.patterns.remove(name);
                }
            }
        }
    }

    /// Hands `message` to each connection that listens on `channel`: how
    /// many it reached, counting a connection once for each pattern of
    /// its that matches, as Redis does.
    pub(super) fn publish(&self, channel: &[u8], message: &[u8]) -> usize {
        let channel: Arc<[u8]> = Arc::from(channel);
        let message: Arc<[u8]> = Arc::from(message);
        let mut listeners = self.listeners.lock();
        let mut reached = 0_usize;
        let mut gone = BTreeSet::new();
        if let Some(inboxes) = listeners.channels.get(&channel) {
            for (id, inbox) in inboxes {
                let heard = Heard::Message {
                    channel: Arc::clone(&channel),
                    message: Arc::clone(&message),
                };
                match inbox.hand(heard) {
                    Handed::Waits => reached = reached.saturating_add(1),
                    Handed::Gone => drop(gone.insert(*id)),
                }
            }
        }
        for (pattern, listening) in &listeners.patterns {
            if !listening.pattern.matches(&channel) {
                continue;
            }
            for (id, inbox) in &listening.inboxes {
                let heard = Heard::Matched {
                    pattern: Arc::clone(pattern),
                    channel: Arc::clone(&channel),
                    message: Arc::clone(&message),
                };
                match inbox.hand(heard) {
                    Handed::Waits => reached = reached.saturating_add(1),
                    Handed::Gone => drop(gone.insert(*id)),
                }
            }
        }
        for id in gone {
            listeners.forget(id);
        }
        reached
    }

    /// Forgets connection `id`, on every channel and pattern.
    pub(super) fn forget(&self, id: u64) {
        self.listeners.lock().forget(id);
    }

    /// The channels some connection listens on that `pattern` matches,
    /// or all of them.
    pub(super) fn channels(&self, pattern: Option<&Pattern>) -> Vec<Vec<u8>> {
        let mut channels: Vec<Vec<u8>> = self
            .listeners
            .lock()
            .channels
            .keys()
            .filter(|channel| pattern.is_none_or(|pattern| pattern.matches(channel)))
            .map(|channel| channel.to_vec())
            .collect();
        channels.sort_unstable();
        channels
    }

    /// How many connections listen on `channel`, by its name alone.
    pub(super) fn listening(&self, channel: &[u8]) -> usize {
        self.listeners
            .lock()
            .channels
            .get(channel)
            .map_or(0, BTreeMap::len)
    }

    /// How many patterns some connection listens on.
    pub(super) fn patterns(&self) -> usize {
        self.listeners.lock().patterns.len()
    }
}

impl Listeners {
    fn forget(&mut self, id: u64) {
        self.channels.retain(|_, inboxes| {
            let _gone = inboxes.remove(&id);
            !inboxes.is_empty()
        });
        self.patterns.retain(|_, listening| {
            let _gone = listening.inboxes.remove(&id);
            !listening.inboxes.is_empty()
        });
    }
}

#[cfg(test)]
mod tests;
