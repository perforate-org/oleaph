//! Messages published on a channel, handed from the node a client
//! published at to the others that serve clients, which hand each to
//! those who listen there. Like the channels themselves, they are kept
//! nowhere: one a node cannot hand on in time is gone.

use std::fmt;
use std::io;
use std::time::Duration;

use oleaph_raft::{NodeId, Peer, Transport as _};

use crate::connection::{Quic, QuicLink};

/// What a node does with the messages other nodes publish to it.
pub trait Hearing: Send + Sync + fmt::Debug {
    /// Hands `message`, published on `channel` at another node, to those
    /// who listen on it here.
    fn hear(&self, channel: &[u8], message: &[u8]);
}

/// Publishes to one node, each message after the last on a stream of its
/// own, so that they arrive in the order they were published.
#[derive(Debug)]
pub struct Publisher {
    link: QuicLink,
}

impl Publisher {
    /// A publisher to `node`, reached as `peer` from `quic`.
    #[must_use]
    pub fn new(quic: &Quic, node: NodeId, peer: &Peer) -> Self {
        Self {
            link: quic.connect(node, peer),
        }
    }

    /// Hands `message`, published on `channel`, to the node, within
    /// `deadline`.
    ///
    /// # Errors
    ///
    /// When it cannot: the stream and the connection are dropped, and the
    /// next message opens new ones.
    pub async fn publish(
        &mut self,
        channel: &[u8],
        message: &[u8],
        deadline: Duration,
    ) -> io::Result<()> {
        let published = encode(channel, message)?;
        self.link.post_published(&published, deadline).await
    }
}

/// `message` on `channel`, as a node publishes it to another: the
/// channel's length, four bytes little-endian, the channel, then the
/// message.
pub(crate) fn encode(channel: &[u8], message: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(channel.len())
        .map_err(|_| io::Error::other("a channel name too long to publish on"))?;
    let mut published = Vec::with_capacity(
        channel
            .len()
            .saturating_add(message.len())
            .saturating_add(4),
    );
    published.extend_from_slice(&length.to_le_bytes());
    published.extend_from_slice(channel);
    published.extend_from_slice(message);
    Ok(published)
}

/// The channel and the message that `published` holds, if it is whole.
pub(crate) fn decode(published: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = published.split_first_chunk::<4>()?;
    let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
    rest.split_at_checked(length)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};

    #[test]
    fn a_message_decodes_as_it_was_published() {
        let published = encode(b"news", b"hi").unwrap();
        assert_eq!(
            decode(&published),
            Some((&b"news"[..], &b"hi"[..])),
            "whole"
        );
        let empty = encode(b"", b"").unwrap();
        assert_eq!(decode(&empty), Some((&b""[..], &b""[..])), "empty");
        assert_eq!(decode(&published[..5]), None, "cut short");
        assert_eq!(decode(&published[..3]), None, "no length");
    }
}
