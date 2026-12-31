//! Who listens on which channel, for a server: `PUBLISH` hands a message
//! to each connection that listens on its channel, or on a pattern that
//! matches it, and keeps none. A message reaches those who listen when it
//! is published, at most once: one that comes while none listens is gone.

use std::sync::Arc;

use oleaph_doors::listening::{Inbox, Listeners, Message};
use parking_lot::Mutex;

use crate::command::Listened;
use crate::pattern::Pattern;

/// What is published, as a connection hears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Said {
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
    /// A key that it read may hold another value.
    Stale(Arc<[u8]>),
}

impl Message for Said {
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
            Self::Stale(name) => name.len(),
        }
    }
}

/// Who listens on what, for a server.
#[derive(Debug, Default)]
pub(super) struct Hub {
    listening: Mutex<Listening>,
}

/// Each connection that listens, on each channel and pattern.
#[derive(Debug, Default)]
struct Listening {
    channels: Listeners<Arc<[u8]>, Said>,
    /// By each pattern as it is written, and read.
    patterns: Listeners<(Arc<[u8]>, Pattern), Said>,
}

/// The pattern `name`, as it is written and read.
fn pattern(name: &[u8]) -> (Arc<[u8]>, Pattern) {
    (Arc::from(name), Pattern::new(name))
}

impl Hub {
    /// Has connection `id` hear on `inbox` what is published on `name`,
    /// a channel or a pattern as `listened` says.
    pub(super) fn listen(&self, id: u64, listened: Listened, name: &[u8], inbox: &Inbox<Said>) {
        let mut listening = self.listening.lock();
        match listened {
            Listened::Channel => listening.channels.listen(Arc::from(name), id, inbox),
            Listened::Pattern => listening.patterns.listen(pattern(name), id, inbox),
        }
    }

    /// Has connection `id` no longer hear what is published on `name`.
    pub(super) fn ignore(&self, id: u64, listened: Listened, name: &[u8]) {
        let mut listening = self.listening.lock();
        match listened {
            Listened::Channel => listening.channels.leave(name, id),
            Listened::Pattern => listening.patterns.leave(&pattern(name), id),
        }
    }

    /// Hands `message` to each connection that listens on `channel`: how
    /// many it reached, counting a connection once for each pattern of
    /// its that matches, as Redis does.
    pub(super) fn publish(&self, channel: &[u8], message: &[u8]) -> usize {
        let channel: Arc<[u8]> = Arc::from(channel);
        let message: Arc<[u8]> = Arc::from(message);
        let mut listening = self.listening.lock();
        let said = Said::Message {
            channel: Arc::clone(&channel),
            message: Arc::clone(&message),
        };
        let mut reached = listening.channels.hand(&channel, &said);
        let patterns = listening.patterns.places();
        let mut matching: Vec<_> = patterns
            .filter(|(_, pattern)| pattern.matches(&channel))
            .cloned()
            .collect();
        matching.sort_unstable_by(|(one, _), (other, _)| one.cmp(other));
        for matched in matching {
            let told = Said::Matched {
                pattern: Arc::clone(&matched.0),
                channel: Arc::clone(&channel),
                message: Arc::clone(&message),
            };
            reached = reached.saturating_add(listening.patterns.hand(&matched, &told));
        }
        reached
    }

    /// Forgets connection `id`, on every channel and pattern.
    pub(super) fn forget(&self, id: u64) {
        let mut listening = self.listening.lock();
        listening.channels.forget(id);
        listening.patterns.forget(id);
    }

    /// The channels some connection listens on that `pattern` matches,
    /// or all of them.
    pub(super) fn channels(&self, pattern: Option<&Pattern>) -> Vec<Vec<u8>> {
        let mut channels: Vec<Vec<u8>> = self
            .listening
            .lock()
            .channels
            .places()
            .filter(|channel| pattern.is_none_or(|pattern| pattern.matches(channel)))
            .map(|channel| channel.to_vec())
            .collect();
        channels.sort_unstable();
        channels
    }

    /// How many connections listen on `channel`, by its name alone.
    pub(super) fn listening(&self, channel: &[u8]) -> usize {
        self.listening.lock().channels.listening(channel)
    }

    /// How many patterns some connection listens on.
    pub(super) fn patterns(&self) -> usize {
        self.listening.lock().patterns.places().count()
    }
}

#[cfg(test)]
mod tests;
