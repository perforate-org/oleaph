//! The messages replicas exchange, and their binary encoding.
//!
//! One [`Message`], a [`Request`] for the replica of one shard, goes out
//! and one [`Response`] comes back. A transport carries the bytes of
//! [`Message::encode`] and [`Response::encode`] and nothing else, so every
//! transport speaks the same protocol, and the deterministic simulator
//! runs the same encoding as the network.
//!
//! ```text
//! message   = shard u64 | request
//! request   = 1 mail
//! mail      = node u64 from | bytes(peer) | count u32 bytes(cft mail)*
//!
//! response  = 0 refusal | 1 received
//! refusal   = 1 stopped | 2 forged | 3 malformed
//! ```
//!
//! `peer` is as [`Peer::encode`] writes it (see [`Card`]), and `cft mail` as
//! [`oleaph_cft::Mail::encode`]; `bytes(x)` is `x` behind a `u32` length,
//! as `oleaph_codec::put_bytes` writes it.

use std::fmt;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardId;

use crate::types::{NodeId, Peer};

const REFUSED: u8 = 0;
const MAIL: u8 = 1;
const RECEIVED: u8 = 1;

const STOPPED: u8 = 1;
const FORGED: u8 = 2;
const MALFORMED: u8 = 3;

/// A message from one replica to another.
#[derive(Debug)]
#[non_exhaustive]
pub enum Request {
    /// What a replica sends another, oldest first: its core's messages
    /// and its image's transfers. The receiver answers
    /// [`Response::Received`] and hands them to its replica; whatever
    /// they call for comes back as mail of its own.
    Mail {
        /// The replica it comes from.
        from: NodeId,
        /// How the sender is reached, so that the receiver can answer
        /// before it learns of the sender from its shard's members.
        peer: Card,
        /// The mail.
        mails: Vec<oleaph_cft::Mail>,
    },
}

/// How a replica is reached, as its sender wrote it. Cheap to clone.
///
/// It is read into a [`Peer`] only when the receiver does not know it
/// already, since reading a key decompresses a curve point, which costs
/// more than the rest of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card(Arc<[u8]>);

impl Card {
    /// The card of `peer`.
    #[must_use]
    pub fn of(peer: &Peer) -> Self {
        let mut out = Vec::new();
        peer.encode(&mut out);
        Self(out.into())
    }

    /// The peer it names, or `None` when it names none.
    #[must_use]
    pub fn read(&self) -> Option<Peer> {
        let mut reader = Reader::new(&self.0);
        let peer = Peer::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(peer)
    }
}

/// The answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Response {
    /// The receiver did not handle the request.
    Refused(Refusal),
    /// The receiver handed the mail to its replica.
    Received,
}

/// Why a replica did not handle a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The replica has stopped.
    Stopped,
    /// The request claims to come from another replica than the one that
    /// authenticated the connection.
    Forged,
    /// The request does not decode.
    Malformed,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stopped => "the replica has stopped",
            Self::Forged => "the request claims another sender",
            Self::Malformed => "the request does not decode",
        })
    }
}

impl Request {
    /// The replica the request claims to come from.
    #[must_use]
    pub const fn sender(&self) -> NodeId {
        match self {
            Self::Mail { from, .. } => *from,
        }
    }

    /// Appends the request as it goes over the wire.
    fn put(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Mail { from, peer, mails } => {
                out.push(MAIL);
                out.extend_from_slice(&from.get().to_le_bytes());
                put_bytes(out, &peer.0)?;
                let count = u32::try_from(mails.len()).map_err(std::io::Error::other)?;
                out.extend_from_slice(&count.to_le_bytes());
                let mut encoded = Vec::new();
                for mail in mails {
                    encoded.clear();
                    mail.encode(&mut encoded)?;
                    put_bytes(out, &encoded)?;
                }
            }
        }
        Ok(())
    }

    /// Reads a request written by [`Request::put`].
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            MAIL => {
                let from = NodeId::new(reader.read()?);
                let peer = Card(reader.bytes()?.into());
                let mut mails = Vec::new();
                for _ in 0..reader.read::<u32>()? {
                    mails.push(oleaph_cft::Mail::decode(reader.bytes()?)?);
                }
                Ok(Self::Mail { from, peer, mails })
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A [`Request`] for one shard's replica on the receiving node.
#[derive(Debug)]
pub struct Message {
    shard: ShardId,
    request: Request,
}

impl Message {
    /// `request` for the replica of `shard`.
    #[must_use]
    pub const fn new(shard: ShardId, request: Request) -> Self {
        Self { shard, request }
    }

    /// The shard it is for.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The replica it claims to come from; see [`Request::sender`].
    #[must_use]
    pub const fn sender(&self) -> NodeId {
        self.request.sender()
    }

    /// The request.
    #[must_use]
    pub fn into_request(self) -> Request {
        self.request
    }

    /// The message as it goes over the wire: `shard u64 | request`.
    ///
    /// # Errors
    ///
    /// When it holds more than `u32::MAX` mails, or a mail longer than
    /// `u32::MAX` bytes.
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut out = self.shard.get().to_le_bytes().to_vec();
        self.request.put(&mut out)?;
        Ok(out)
    }

    /// Decodes what [`Message::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` is not a whole message.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let shard = ShardId::new(reader.read()?);
        let request = Request::read(&mut reader)?;
        reader.finish()?;
        Ok(Self { shard, request })
    }
}

impl Response {
    /// The response as it goes over the wire.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Refused(refusal) => vec![
                REFUSED,
                match refusal {
                    Refusal::Stopped => STOPPED,
                    Refusal::Forged => FORGED,
                    Refusal::Malformed => MALFORMED,
                },
            ],
            Self::Received => vec![RECEIVED],
        }
    }

    /// Decodes what [`Response::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` is not a whole response.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let response = match reader.read::<u8>()? {
            REFUSED => Self::Refused(match reader.read::<u8>()? {
                STOPPED => Refusal::Stopped,
                FORGED => Refusal::Forged,
                MALFORMED => Refusal::Malformed,
                other => return Err(DecodeError::Tag(other)),
            }),
            RECEIVED => Self::Received,
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_cft::{Index, Message as Core, Position, Term, Transfer, Verdict};
    use oleaph_codec::DecodeError;
    use oleaph_shard::ShardId;
    use proptest::prelude::*;

    use super::{Card, Message, Refusal, Request, Response};
    use crate::types::NodeId;
    use crate::types::testing::peer;

    fn mail() -> impl Strategy<Value = oleaph_cft::Mail> {
        (
            any::<u64>(),
            any::<u32>(),
            proptest::collection::vec(any::<u8>(), 0..8),
        )
            .prop_flat_map(|(term, index, bytes)| {
                let term = Term::new(term);
                let at = Position::new(Index::new(7), term);
                prop_oneof![
                    Just(oleaph_cft::Mail::Core(Core::Vote {
                        term,
                        verdict: Verdict::Granted,
                        testimony: Vec::new(),
                    })),
                    Just(oleaph_cft::Mail::Image(Transfer::Want {
                        term,
                        at,
                        lacks: vec![index],
                    })),
                    Just(oleaph_cft::Mail::Image(Transfer::Chunk {
                        term,
                        at,
                        index,
                        bytes,
                    })),
                ]
            })
    }

    fn request() -> impl Strategy<Value = Request> {
        (1..9_u64, proptest::collection::vec(mail(), 0..3)).prop_map(|(from, mails)| {
            Request::Mail {
                from: NodeId::new(from),
                peer: Card::of(&peer(from)),
                mails,
            }
        })
    }

    fn response() -> impl Strategy<Value = Response> {
        prop_oneof![
            Just(Response::Received),
            prop_oneof![
                Just(Refusal::Stopped),
                Just(Refusal::Forged),
                Just(Refusal::Malformed),
            ]
            .prop_map(Response::Refused),
        ]
    }

    #[test]
    fn a_request_names_its_sender() {
        let request = Request::Mail {
            from: NodeId::new(2),
            peer: Card::of(&peer(2)),
            mails: Vec::new(),
        };
        assert_eq!(request.sender(), NodeId::new(2));
        let message = Message::new(ShardId::FIRST, request);
        assert_eq!(message.sender(), NodeId::new(2));
    }

    #[test]
    fn a_card_names_its_peer_and_nothing_else() {
        let card = Card::of(&peer(3));
        assert_eq!(card.read(), Some(peer(3)));
        let mut longer = card.0.to_vec();
        longer.push(0);
        assert_eq!(Card(longer.into()).read(), None, "trailing bytes");
        let shorter = &card.0[..card.0.len() - 1];
        assert_eq!(Card(shorter.into()).read(), None, "cut short");
    }

    #[test]
    fn refusals_explain_themselves() {
        for (refusal, text) in [
            (Refusal::Stopped, "the replica has stopped"),
            (Refusal::Forged, "the request claims another sender"),
            (Refusal::Malformed, "the request does not decode"),
        ] {
            assert_eq!(refusal.to_string(), text, "{refusal:?}");
        }
    }

    #[test]
    fn unknown_tags_and_trailing_bytes_are_rejected() {
        for bytes in [vec![9], vec![0, 4], vec![0, 0]] {
            assert!(
                matches!(Response::decode(&bytes), Err(DecodeError::Tag(_))),
                "{bytes:?}"
            );
        }
        let unknown = [&1_u64.to_le_bytes()[..], &[0]].concat();
        assert!(
            matches!(Message::decode(&unknown), Err(DecodeError::Tag(0))),
            "request tag"
        );
        let mut encoded = Response::Refused(Refusal::Stopped).encode();
        encoded.push(0);
        assert!(
            matches!(Response::decode(&encoded), Err(DecodeError::Trailing)),
            "trailing"
        );
    }

    proptest! {
        #[test]
        fn messages_roundtrip(request in request(), shard in any::<u64>()) {
            let message = Message::new(ShardId::new(shard), request);
            let encoded = message.encode().unwrap();
            let decoded = Message::decode(&encoded).unwrap();
            prop_assert_eq!(decoded.shard(), message.shard());
            prop_assert_eq!(decoded.sender(), message.sender());
            prop_assert_eq!(decoded.encode().unwrap(), encoded);
            prop_assert_eq!(format!("{decoded:?}"), format!("{message:?}"));
        }

        #[test]
        fn responses_roundtrip(response in response()) {
            let encoded = response.encode();
            let decoded = Response::decode(&encoded).unwrap();
            prop_assert_eq!(decoded.encode(), encoded);
            prop_assert_eq!(format!("{decoded:?}"), format!("{response:?}"));
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..96)) {
            drop(Message::decode(&bytes));
            drop(Response::decode(&bytes));
        }

        #[test]
        fn every_cut_of_a_message_is_rejected(request in request(), cut in any::<prop::sample::Index>()) {
            let encoded = Message::new(ShardId::FIRST, request).encode().unwrap();
            let len = cut.index(encoded.len());
            prop_assert!(Message::decode(&encoded[..len]).is_err());
        }
    }
}
