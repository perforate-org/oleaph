//! What replicas send each other, and how it reaches them.

use std::io;

use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;

use crate::image::Transfer;
use crate::log::Entry;
use crate::message::Message;

/// Carries messages to the other replicas of the shard.
///
/// A replica calls its link while it holds its core, so a link hands
/// messages on (to a socket, a queue) and never into another replica's
/// [`Handle`](super::Handle) on the same thread: two replicas sending to each other would
/// each wait for the other's core.
pub trait Link: Send + 'static {
    /// Queues `mail` for `to`.
    fn send(&mut self, to: NodeId, mail: Mail);

    /// Sends everything queued. Called before the core's lock is let go.
    fn flush(&mut self);
}

/// What replicas send each other: a core's message, or part of an
/// image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mail {
    /// For the core.
    Core(Message),
    /// For the replica's image of its machine.
    Image(Transfer),
}

impl Mail {
    /// About how many bytes it takes of what grows with a log or an image:
    /// a few more for the rest of it.
    #[must_use]
    pub fn weight(&self) -> usize {
        match self {
            Self::Core(Message::Append(append)) => {
                let bytes = append.entries().iter().map(Entry::weight);
                bytes.fold(0, usize::saturating_add)
            }
            Self::Core(_) => 0,
            Self::Image(transfer) => transfer.weight(),
        }
    }

    /// Appends its binary form to `out`.
    ///
    /// # Errors
    ///
    /// When it is too long to encode ([`Message::encode`],
    /// [`Transfer::encode`]).
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Core(message) => message.encode(out),
            Self::Image(transfer) => transfer.encode(out),
        }
    }

    /// Reads mail that takes up all of `bytes`.
    ///
    /// # Errors
    ///
    /// As [`Message::decode`] and [`Transfer::decode`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        match bytes.first() {
            Some(&tag) if Transfer::tags(tag) => Transfer::decode(bytes).map(Self::Image),
            _ => Message::decode(bytes).map(Self::Core),
        }
    }
}

impl From<Message> for Mail {
    fn from(message: Message) -> Self {
        Self::Core(message)
    }
}
