//! What a session asks for besides its writes: outcalls, and messages to
//! publish to those who listen on the channels of the app that runs it.
//!
//! A published message is no part of the shard's state: it is told as the
//! call applies ([`Noted::Published`](crate::Noted::Published)), and is
//! gone unless someone passes it on.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::outcall::Outcall;
use crate::error::{Error, Result};

/// The tag of [`Said::Text`].
const TEXT: u8 = 0;
/// The tag of [`Said::Bytes`].
const BYTES: u8 = 1;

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

    /// Appends `channel | 0 | text` or `channel | 1 | bytes`, each length
    /// prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, self.channel.as_bytes()).map_err(Error::too_large)?;
        let (tag, said) = match &self.said {
            Said::Text(text) => (TEXT, text.as_bytes()),
            Said::Bytes(bytes) => (BYTES, &**bytes),
        };
        out.push(tag);
        put_bytes(out, said).map_err(Error::too_large)
    }

    /// How many bytes its channel's name and what it says are.
    #[must_use]
    pub const fn size(&self) -> usize {
        let said = match &self.said {
            Said::Text(text) => text.len(),
            Said::Bytes(bytes) => bytes.len(),
        };
        self.channel.len().saturating_add(said)
    }

    /// Reads what [`Published::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let channel = text(reader)?;
        let said = match reader.read::<u8>()? {
            TEXT => Said::Text(text(reader)?),
            BYTES => Said::Bytes(reader.bytes()?.into()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { channel, said })
    }
}

/// The length prefixed text next in `reader`.
fn text(reader: &mut Reader<'_>) -> Result<Box<str>, DecodeError> {
    let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Ok(text.into())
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

    /// Whether the shard alone sees to all the outcalls it asks for: timers and
    /// messages to apps.
    pub(crate) fn is_for_the_shard(&self) -> bool {
        self.outcalls.iter().all(Outcall::is_for_the_shard)
    }

    /// The outcalls it asks for.
    pub(crate) fn outcalls(&self) -> &[Outcall] {
        &self.outcalls
    }

    /// The outcalls, and the messages to publish, each in the order they
    /// were asked for.
    pub(crate) fn into_parts(self) -> (Vec<Outcall>, Vec<Published>) {
        (self.outcalls, self.published)
    }
}
