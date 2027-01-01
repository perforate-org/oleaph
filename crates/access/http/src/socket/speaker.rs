//! `WebSockets` whose client signs what it says ([`SIGNED`]): each frame,
//! read as the event it tells an app's handler of.
//!
//! What the client signs is the very request the handler is asked with, a
//! `POST` of the event, so it is checked as any signed request is
//! ([`crate::Signer`]), by the node and by the members of a Byzantine fault
//! tolerant shard alike. A frame leaves out what both sides know:
//!
//! ```text
//! the first: nonce u128 | chain | expiry u64 | signature
//! the rest:  expiry u64 | signature | event
//! ```

use std::io;

use hyper::Method;
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{Chain, Signature};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    CONNECTION_ID, CONNECTION_MESSAGE, Deadline, Header, RequestHead, Said, SignedRequest,
    connection_of,
};

use super::events::{EVENTS, Event, decode, encode};
use crate::Apps;
use crate::signed::{Forged, Proven, Signer, Signing};

/// The subprotocol a client asks for whose frames it signs.
///
/// A browser sets no header of the request that opens a `WebSocket`, so the
/// signature comes in the frames after it.
pub const SIGNED: &str = "oleaph.signed";

/// What a connection was opened to: its host, and its path and query.
type Line = (Box<str>, Box<str>);

/// The request a client signs to say `body` as the message `number` of the
/// connection `id` that it opened to `line`.
fn head((host, target): &Line, (id, number): (&str, u64), expiry: Deadline) -> RequestHead {
    let headers: Vec<Header> = vec![
        (CONNECTION_ID.into(), id.as_bytes().to_vec()),
        (CONNECTION_MESSAGE.into(), number.to_string().into_bytes()),
        (CONTENT_TYPE.as_str().into(), EVENTS.as_bytes().to_vec()),
    ];
    RequestHead::new((Method::POST.as_str(), host, target), headers, expiry)
}

/// What a client says on a `WebSocket` whose frames it signs.
///
/// The connection asks for the subprotocol [`SIGNED`]; its first frame
/// comes with this ([`Speaking::opening`]), each after it from this, in
/// order, and all are binary.
#[derive(Debug, Clone)]
pub struct Speaking {
    signer: Signer,
    line: Line,
    id: String,
    next: u64,
}

impl Speaking {
    /// Opens a connection as `signer` to `host` (its `Host` header, with the
    /// port if it names one) and `target` (its path and query): what the
    /// client says on it, and its first frame, which expires at `expiry`.
    ///
    /// `nonce` tells the connection from the caller's others, and has to be
    /// random: whoever knows the connection's name can tell the app that it
    /// ended.
    ///
    /// # Errors
    ///
    /// When the chain or the signature does not encode.
    pub fn opening(
        signer: Signer,
        (host, target): (&str, &str),
        nonce: u128,
        expiry: Deadline,
    ) -> io::Result<(Self, Vec<u8>)> {
        let mut speaking = Self {
            line: (host.into(), target.into()),
            id: connection_of(signer.principal(), nonce),
            signer,
            next: 0,
        };
        let (chain, proof) = speaking.signed(&encode(&[Event::Open]), expiry)?;
        let frame = [nonce.to_le_bytes().as_slice(), &chain, &proof].concat();
        Ok((speaking, frame))
    }

    /// The frame that says `said`, which expires at `expiry`.
    ///
    /// # Errors
    ///
    /// When the signature does not encode.
    pub fn say(&mut self, said: &Said, expiry: Deadline) -> io::Result<Vec<u8>> {
        self.event(&Event::from(said), expiry)
    }

    /// The frame that closes the connection with `code` and `reason`, which
    /// expires at `expiry`: the app is told of a close without it as of a
    /// connection that dropped.
    ///
    /// # Errors
    ///
    /// When the signature does not encode.
    pub fn close(&mut self, code: u16, reason: &str, expiry: Deadline) -> io::Result<Vec<u8>> {
        let content = [&code.to_be_bytes(), reason.as_bytes()].concat();
        self.event(&Event::Close(content), expiry)
    }

    fn event(&mut self, event: &Event, expiry: Deadline) -> io::Result<Vec<u8>> {
        let body = encode(std::slice::from_ref(event));
        let (_, signed) = self.signed(&body, expiry)?;
        Ok([signed, body].concat())
    }

    /// The chain, and `expiry | signature` of the next message, of `body`.
    fn signed(&mut self, body: &[u8], expiry: Deadline) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let head = head(&self.line, (&self.id, self.next), expiry);
        let (chain, signature) = self.signer.proof(head, body)?;
        self.next = self.next.saturating_add(1);
        let expiry = expiry.millis().to_le_bytes();
        Ok((chain, [expiry.as_slice(), &signature].concat()))
    }
}

/// The client of a connection whose frames it signs, as the node hears it.
#[derive(Debug)]
pub(super) struct Speaker {
    line: Line,
    chain: Chain,
    id: String,
    next: u64,
}

/// A frame a client signed, as its app's handler is told of it.
#[derive(Debug)]
pub(super) struct Told {
    event: Event,
    /// The event as the client wrote it.
    body: Vec<u8>,
    /// The message's number on its connection.
    number: u64,
    signing: Signing,
}

impl Told {
    /// What the client said.
    pub(super) const fn event(&self) -> &Event {
        &self.event
    }

    /// The headers, the body and the signer of the request that asks the
    /// handler of it, on a connection each of whose requests has `headers`.
    pub(super) fn into_request(self, headers: &HeaderMap) -> (HeaderMap, Vec<u8>, Signing) {
        let mut headers = headers.clone();
        let _none = headers.insert(CONNECTION_MESSAGE, HeaderValue::from(self.number));
        (headers, self.body, self.signing)
    }
}

/// Why a frame says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum Unheard {
    /// It does not read.
    #[error("a frame of this subprotocol holds one signed event")]
    Malformed,
    /// It does not speak for the caller.
    #[error("{0}")]
    Forged(#[from] Forged),
    /// What it asks for would burn more than whoever opened the connection
    /// may.
    #[error("no fuel is left for more messages: try again later")]
    Spent,
}

impl From<DecodeError> for Unheard {
    fn from(_: DecodeError) -> Self {
        Self::Malformed
    }
}

impl Speaker {
    /// Who opens a connection to `line` with `frame`, its first, to
    /// an app of the space that `to` names, and what the handler is told.
    pub(super) async fn opening(
        line: Line,
        frame: &[u8],
        to: (&impl Apps, SpaceId),
    ) -> Result<(Self, Told), Unheard> {
        let mut reader = Reader::new(frame);
        let nonce = reader.take(size_of::<u128>())?;
        let nonce = u128::from_le_bytes(nonce.try_into().map_err(|_| Unheard::Malformed)?);
        let chain = Chain::decode(&mut reader)?;
        let mut speaker = Self {
            id: connection_of(chain.sender(), nonce),
            line,
            chain,
            next: 0,
        };
        let signed = signature(&mut reader)?;
        reader.finish()?;
        let told = speaker
            .told((Event::Open, encode(&[Event::Open])), signed, to)
            .await?;
        Ok((speaker, told))
    }

    /// What `frame`, the next of the connection, tells the handler, as
    /// [`Speaker::opening`].
    pub(super) async fn hear(
        &mut self,
        frame: &[u8],
        to: (&impl Apps, SpaceId),
    ) -> Result<Told, Unheard> {
        let mut reader = Reader::new(frame);
        let signed = signature(&mut reader)?;
        let body = reader.rest().to_vec();
        let mut events = decode(&body).map_err(|_| Unheard::Malformed)?.into_iter();
        let (Some(event @ (Event::Text(_) | Event::Binary(_) | Event::Close(_))), None) =
            (events.next(), events.next())
        else {
            return Err(Unheard::Malformed);
        };
        self.told((event, body), signed, to).await
    }

    /// `event`, whose `body` the caller signed with `signature`, if it did.
    async fn told(
        &mut self,
        (event, body): (Event, Vec<u8>),
        (expiry, signature): (Deadline, Signature),
        to: (&impl Apps, SpaceId),
    ) -> Result<Told, Unheard> {
        let number = self.next;
        let head = head(&self.line, (&self.id, number), expiry);
        let request = SignedRequest::new(head, self.chain.clone(), signature);
        let (apps, space) = to;
        let checking = (Deadline::of(apps.now()), apps.trust());
        let proven = Proven::checked(request, &body, checking)?;
        let signing = proven.on(apps, space).await?;
        self.next = number.saturating_add(1);
        Ok(Told {
            event,
            body,
            number,
            signing,
        })
    }

    /// Names the connection in `headers`, those of each request about it.
    pub(super) fn name(&self, headers: &mut HeaderMap) {
        if let Ok(id) = HeaderValue::from_str(&self.id) {
            let _before = headers.insert(HeaderName::from_static(CONNECTION_ID), id);
        }
    }
}

/// `expiry | signature` off the front of `reader`.
fn signature(reader: &mut Reader<'_>) -> Result<(Deadline, Signature), DecodeError> {
    let expiry = Deadline::from_millis(reader.read::<u64>()?);
    Ok((expiry, Signature::decode(reader)?))
}
