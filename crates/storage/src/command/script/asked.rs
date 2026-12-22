//! What a session asks for besides its writes: outcalls, and messages to
//! publish to those who listen on the channels of the app that runs it.
//!
//! A published message is no part of the shard's state: it is told as the
//! call applies ([`Noted::Published`](crate::Noted::Published)), and is
//! gone unless someone passes it on.

use crate::command::outcall::Outcall;

/// A message on a channel of the app that publishes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    channel: Box<str>,
    said: Said,
}

/// What a published message says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a message is text or bytes, as a WebSocket's is"
)]
pub enum Said {
    /// Text.
    Text(Box<str>),
    /// Bytes.
    Bytes(Box<[u8]>),
}

impl Published {
    /// `said` on `channel`.
    #[must_use]
    pub fn new(channel: &str, said: Said) -> Self {
        Self {
            channel: channel.into(),
            said,
        }
    }

    /// The channel's name, among those of the app.
    #[must_use]
    pub const fn channel(&self) -> &str {
        &self.channel
    }

    /// What it says.
    #[must_use]
    pub const fn said(&self) -> &Said {
        &self.said
    }
}

/// What a call asks for besides its writes, once they apply: outcalls,
/// and messages to publish.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    outcalls: Vec<Outcall>,
    published: Vec<Published>,
}

impl Asked {
    /// Nothing yet.
    pub(crate) const fn nothing() -> Self {
        Self {
            outcalls: Vec::new(),
            published: Vec::new(),
        }
    }

    /// Asks for `outcall` too.
    pub(crate) fn call_out(&mut self, outcall: Outcall) {
        self.outcalls.push(outcall);
    }

    /// Asks to publish `published`, after those before.
    pub(crate) fn publish(&mut self, published: Published) {
        self.published.push(published);
    }

    /// Whether it asks for nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.outcalls.is_empty() && self.published.is_empty()
    }

    /// The outcalls, and the messages to publish, each in the order they
    /// were asked for.
    pub(crate) fn into_parts(self) -> (Vec<Outcall>, Vec<Published>) {
        (self.outcalls, self.published)
    }
}
