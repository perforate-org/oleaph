//! Messages published on a channel, handed from the node a client
//! published at to the others that serve clients, which hand each to
//! those who listen there. Like the channels themselves, they are kept
//! nowhere: one a node cannot hand on in time is gone.

use std::fmt;
use std::io;
use std::time::Duration;

use oleaph_raft::{NodeId, Peer, Transport as _};

use crate::connection::{Quic, QuicLink};

/// Whose channels a message is published on: each kind of client has
/// channels of its own, which no other kind hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a node hands each plane to those who listen on it, so a new one must fail to build until a node does"
)]
pub enum Plane {
    /// Redis clients' channels.
    Redis,
    /// The channels apps' `WebSockets` listen on.
    Apps,
    /// The same channels, as a member of a BFT shard's committee says the
    /// shard's apps published on them: each after its `Notice`.
    Committee,
    /// `PostgreSQL` clients' channels.
    Postgres,
    /// The same channels, as a member of a BFT shard's committee says the
    /// shard's transactions told on them: each after its `Notice`, which the
    /// shard's space alone comes after.
    Transactions,
}

impl Plane {
    /// The byte that names it.
    const fn byte(self) -> u8 {
        match self {
            Self::Redis => 0,
            Self::Apps => 1,
            Self::Committee => 2,
            Self::Postgres => 3,
            Self::Transactions => 4,
        }
    }

    /// The plane `byte` names, if it names one.
    const fn of(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Redis),
            1 => Some(Self::Apps),
            2 => Some(Self::Committee),
            3 => Some(Self::Postgres),
            4 => Some(Self::Transactions),
            _ => None,
        }
    }
}

/// What a node does with the messages other nodes publish to it.
pub trait Hearing: Send + Sync + fmt::Debug {
    /// Hands `message`, published on `channel` of `plane` at the
    /// node `from`, to those who listen on it here.
    fn hear(&self, from: NodeId, plane: Plane, channel: &[u8], message: &[u8]);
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

    /// Hands `message`, published on `channel` of `plane`, to the node,
    /// within `deadline`.
    ///
    /// # Errors
    ///
    /// When it cannot: the stream and the connection are dropped, and the
    /// next message opens new ones.
    pub async fn publish(
        &mut self,
        (plane, channel): (Plane, &[u8]),
        message: &[u8],
        deadline: Duration,
    ) -> io::Result<()> {
        let published = encode((plane, channel), message)?;
        self.link.post_published(&published, deadline).await
    }
}

/// `message` on `channel` of `plane`, as a node publishes it to another:
/// the plane's byte, the channel's length, four bytes little-endian, the
/// channel, then the message.
pub(crate) fn encode((plane, channel): (Plane, &[u8]), message: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(channel.len())
        .map_err(|_| io::Error::other("a channel name too long to publish on"))?;
    let mut published = Vec::with_capacity(
        channel
            .len()
            .saturating_add(message.len())
            .saturating_add(5),
    );
    published.push(plane.byte());
    published.extend_from_slice(&length.to_le_bytes());
    published.extend_from_slice(channel);
    published.extend_from_slice(message);
    Ok(published)
}

/// The plane, the channel and the message that `published` holds, if it
/// is whole.
pub(crate) fn decode(published: &[u8]) -> Option<(Plane, &[u8], &[u8])> {
    let (plane, rest) = published.split_first()?;
    let plane = Plane::of(*plane)?;
    let (length, rest) = rest.split_first_chunk::<4>()?;
    let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
    let (channel, message) = rest.split_at_checked(length)?;
    Some((plane, channel, message))
}

#[cfg(test)]
mod tests {
    use super::{Plane, decode, encode};

    #[test]
    fn a_message_decodes_as_it_was_published() {
        let published = encode((Plane::Redis, b"news"), b"hi").unwrap();
        assert_eq!(
            decode(&published),
            Some((Plane::Redis, &b"news"[..], &b"hi"[..])),
            "whole"
        );
        let empty = encode((Plane::Apps, b""), b"").unwrap();
        assert_eq!(
            decode(&empty),
            Some((Plane::Apps, &b""[..], &b""[..])),
            "empty"
        );
        assert_eq!(decode(&published[..6]), None, "cut short");
        assert_eq!(decode(&published[..4]), None, "no length");
        assert_eq!(decode(&[]), None, "no plane");
        let mut elsewhere = published;
        elsewhere[0] = 5;
        assert_eq!(decode(&elsewhere), None, "no such plane");
        let vouched = encode((Plane::Committee, b"news"), b"hi").unwrap();
        let told = (Plane::Committee, &b"news"[..], &b"hi"[..]);
        assert_eq!(decode(&vouched), Some(told));
        let notified = encode((Plane::Postgres, b"news"), b"hi").unwrap();
        let notice = (Plane::Postgres, &b"news"[..], &b"hi"[..]);
        assert_eq!(decode(&notified), Some(notice));
        let committed = encode((Plane::Transactions, b"news"), b"hi").unwrap();
        let heard = (Plane::Transactions, &b"news"[..], &b"hi"[..]);
        assert_eq!(decode(&committed), Some(heard));
    }
}
