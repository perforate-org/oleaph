//! A request its caller signed: what proves, to whoever holds it, that the
//! caller asked an app for what the call that carries it does.
//!
//! The caller signs the request itself, not the call: the node in between
//! makes the call, as a gateway does, and signs what it hands the shard as
//! itself. A replica of a Byzantine fault tolerant shard does not take that
//! node's word. It makes the call of the signed request again and takes only
//! that one, so the node can change nothing of it, nor show the app a header
//! the caller did not sign.

use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Broken, Chain, Principal, Root, Signature, SigningKey, Trust, Word};
use sha2::{Digest as _, Sha256};

use super::message::Delivery;
use super::{Header, put_headers, read_headers, text};
use crate::across::Deadline;
use crate::error::{Error, Result};

/// What the session key of a request's caller signs first, so that no
/// signature made for another purpose passes for a request's.
const DOMAIN: &[u8] = b"oleaph 2026-12 http request";

/// How far ahead a request may expire, at most: how long a shard keeps
/// what it replied to a signed update.
pub const MOST_AHEAD: Duration = Duration::from_secs(5 * 60);

/// How far a replica's clock may be behind that of the node which took a
/// request in, at most: a shard's clock is its last block's.
const BEHIND: Duration = Duration::from_secs(60);

/// What time it is, by whose clock: how far ahead a request may expire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Clock {
    /// By that of the node that takes the request in.
    Node(Deadline),
    /// By a shard's, which may be a little behind the node's.
    Shard(Deadline),
}

impl Clock {
    /// What time it is, and how far ahead a request may expire at most.
    const fn reads(self) -> (Deadline, Duration) {
        match self {
            Self::Node(now) => (now, MOST_AHEAD),
            Self::Shard(now) => (now, MOST_AHEAD.saturating_add(BEHIND)),
        }
    }
}

/// What of a request its caller signs besides its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    method: Box<str>,
    /// In lowercase.
    host: Box<str>,
    target: Box<str>,
    /// The headers the signature covers, besides the host.
    headers: Vec<Header>,
    expiry: Deadline,
}

impl RequestHead {
    /// Of a request of `method` to `host` (its `Host` header, with the
    /// port if it names one) and `target` (its path and query), whose
    /// signature covers `headers` too, their names in lowercase, and which
    /// expires at `expiry`, in whole milliseconds, as the caller signs it.
    #[must_use]
    pub fn new(
        (method, host, target): (&str, &str, &str),
        headers: Vec<Header>,
        expiry: Deadline,
    ) -> Self {
        Self {
            method: method.into(),
            host: host.to_ascii_lowercase().into(),
            target: target.into(),
            headers,
            // No more than the signature covers: what is finer could be
            // changed on the way.
            expiry: Deadline::from_millis(expiry.millis()),
        }
    }

    /// Appends `method | host | target | headers | expiry u64`, each name
    /// length prefixed, the expiry in milliseconds.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        for part in [&self.method, &self.host, &self.target] {
            put_bytes(out, part.as_bytes()).map_err(Error::too_large)?;
        }
        put_headers(out, &self.headers)?;
        out.extend_from_slice(&self.expiry.millis().to_le_bytes());
        Ok(())
    }

    /// Reads what [`RequestHead::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            method: text(reader.bytes()?)?,
            host: text(reader.bytes()?)?,
            target: text(reader.bytes()?)?,
            headers: read_headers(reader)?,
            expiry: Deadline::from_millis(reader.read()?),
        })
    }

    /// Whether the request may still be taken at `now`, and expires `ahead`
    /// of it at most.
    fn is_timely(&self, now: Deadline, ahead: Duration) -> bool {
        let latest = now.after(ahead);
        !self.expiry.has_passed(now) && !latest.has_passed(self.expiry)
    }

    /// The request with `body`, signed by `session`, the key at the end of
    /// `chain`.
    ///
    /// # Errors
    ///
    /// When a part is too long to encode.
    pub fn sign(self, body: &[u8], chain: Chain, session: &SigningKey) -> Result<SignedRequest> {
        let signature = session.sign(&self.message(chain.sender(), body)?);
        Ok(SignedRequest::new(self, chain, signature))
    }

    /// The bytes the session key signs for the request of `sender` with `body`.
    ///
    /// The sender is there because anyone can have a key speak for them that is
    /// not theirs: else whoever sees the request could send it on under a
    /// chain of their own, and what it writes would be in their account. The
    /// host names the app as much as the path does, once apps are served
    /// at origins of their own: a request signed for one app is not
    /// another's. A request that covers no headers ends with its expiry.
    fn message(&self, sender: Principal, body: &[u8]) -> Result<Vec<u8>> {
        let mut out = DOMAIN.to_vec();
        put_bytes(&mut out, sender.as_bytes()).map_err(Error::too_large)?;
        for part in [&self.method, &self.host, &self.target] {
            put_bytes(&mut out, part.as_bytes()).map_err(Error::too_large)?;
        }
        out.extend_from_slice(&Sha256::digest(body));
        out.extend_from_slice(&self.expiry.millis().to_le_bytes());
        if !self.headers.is_empty() {
            put_headers(&mut out, &self.headers)?;
        }
        Ok(out)
    }
}

/// A request its caller signed, but for its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRequest {
    head: RequestHead,
    chain: Chain,
    signature: Signature,
}

/// Why a signed request does not speak for its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Forged {
    /// The chain does not let its last key speak for the caller.
    #[error("the chain does not check out: {0}")]
    Broken(Broken),
    /// The session key did not sign this request.
    #[error("the signature is not the session key's, for this request")]
    Signature,
    /// It expired, or expires too far ahead.
    #[error("the request expired, or expires more than five minutes ahead")]
    Expiry,
}

impl SignedRequest {
    /// The request of `head`, which `signature` signs with the key at the
    /// end of `chain`, if it checks out.
    #[must_use]
    pub const fn new(head: RequestHead, chain: Chain, signature: Signature) -> Self {
        Self {
            head,
            chain,
            signature,
        }
    }

    /// The word of an app that lets its keys speak for the caller, if one does.
    #[must_use]
    pub fn word(&self) -> Option<&Word> {
        if let Root::Word(word) = self.chain.root() {
            Some(word)
        } else {
            None
        }
    }

    /// What proves whose it is to one who has the rest: the chain that lets
    /// its session key speak for its caller, and that key's signature.
    #[must_use]
    pub fn into_proof(self) -> (Chain, Signature) {
        (self.chain, self.signature)
    }

    /// Its method, the host it is to, in lowercase, with the port if it
    /// names one, its path and query, and the other headers the signature
    /// covers.
    #[must_use]
    pub fn parts(&self) -> (&str, &str, &str, &[Header]) {
        let head = &self.head;
        (&head.method, &head.host, &head.target, &head.headers)
    }

    /// Whom it speaks for, once it checks out, and what delivers an update
    /// it asks for, with `body`, once, until it expires: the same request
    /// of another caller is another one.
    ///
    /// # Errors
    ///
    /// When a part of the request is too long to encode.
    pub fn identity(&self, body: &[u8]) -> Result<(Principal, Delivery)> {
        let sender = self.chain.sender();
        let named = self.head.message(sender, body)?;
        Ok((sender, Delivery::of(&named, self.head.expiry)))
    }

    /// Who made the request, with `body`, as `trust` checks when it is
    /// `clock`.
    ///
    /// # Errors
    ///
    /// As [`Forged`] says.
    pub fn verify(&self, body: &[u8], clock: Clock, trust: &Trust) -> Result<Principal, Forged> {
        self.stands(clock, trust)?;
        if !self.is_signed(body) {
            return Err(Forged::Signature);
        }
        Ok(self.chain.sender())
    }

    /// Checks what of [`SignedRequest::verify`] depends on when it is: that
    /// the request may be taken when it is `clock`, and that its chain lets
    /// its last key speak then, as `trust` checks.
    ///
    /// # Errors
    ///
    /// As [`Forged`] says.
    pub fn stands(&self, clock: Clock, trust: &Trust) -> Result<(), Forged> {
        let (now, ahead) = clock.reads();
        if !self.head.is_timely(now, ahead) {
            return Err(Forged::Expiry);
        }
        let session = self.chain.session(now.nanos(), trust);
        session.map(|_| ()).map_err(Forged::Broken)
    }

    /// Whether the last key of its chain signed the request with `body`: the
    /// same whenever it is asked.
    #[must_use]
    pub fn is_signed(&self, body: &[u8]) -> bool {
        let message = self.head.message(self.chain.sender(), body);
        message.is_ok_and(|message| self.chain.last().verify(&message, &self.signature))
    }

    /// The keys that speak for its caller, as their chain encodes in the
    /// request: most of its bytes, and the same in all it signs for a while.
    #[must_use]
    pub fn keys(&self) -> Vec<u8> {
        let mut keys = Vec::new();
        // Writing to memory does not fail.
        let _chain = self.chain.encode(&mut keys);
        keys
    }

    /// Appends `0` for none, or `1 | head | chain | signature`, the head as
    /// [`RequestHead::encode`] says.
    pub(crate) fn put(request: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        let Some(Self {
            head,
            chain,
            signature,
        }) = request
        else {
            out.push(NONE);
            return Ok(());
        };
        out.push(SOME);
        head.encode(out)?;
        chain.encode(out).map_err(Error::too_large)?;
        signature.encode(out).map_err(Error::too_large)
    }

    /// Reads what [`SignedRequest::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NONE => return Ok(None),
            SOME => {}
            other => return Err(DecodeError::Tag(other)),
        }
        let head = RequestHead::decode(reader)?;
        let chain = Chain::decode(reader)?;
        let signature = Signature::decode(reader)?;
        Ok(Some(Self::new(head, chain, signature)))
    }
}

/// The tag of no request.
const NONE: u8 = 0;
/// The tag of a request.
const SOME: u8 = 1;
