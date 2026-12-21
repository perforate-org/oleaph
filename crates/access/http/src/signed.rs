//! Who made a request: the principal whose key signed it, or no one.
//!
//! See the crate's documentation for the headers that name a caller.

use std::io;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Uri};
use oleaph_codec::Reader;
use oleaph_crypto::{Broken, Chain, Principal, Signature, SigningKey, Trust};
use oleaph_storage::{Call, Caller, Deadline, Delivery};
use sha2::{Digest as _, Sha256};

/// What the session key of a request's caller signs first, so that no
/// signature made for another purpose passes for a request's.
const DOMAIN: &[u8] = b"oleaph 2026-12 http request";

/// The header that holds the caller's chain.
const CHAIN: HeaderName = HeaderName::from_static("oleaph-chain");
/// The header that holds the session key's signature.
const SIGNATURE: HeaderName = HeaderName::from_static("oleaph-signature");
/// The header that holds the moment the request expires.
const EXPIRY: HeaderName = HeaderName::from_static("oleaph-expiry");

/// How far ahead a request may expire, at most: how long a shard keeps
/// what it replied to a signed update.
pub const MOST_AHEAD: Duration = Duration::from_secs(5 * 60);

/// Who signs the requests a client makes: a key that speaks for the
/// caller, directly or through a chain of delegations.
#[derive(Debug, Clone)]
pub struct Signer {
    chain: Chain,
    session: SigningKey,
}

impl Signer {
    /// Signs as the caller `chain` authenticates, with `session`, the key
    /// at its end.
    #[must_use]
    pub const fn new(chain: Chain, session: SigningKey) -> Self {
        Self { chain, session }
    }

    /// The headers that name the caller of a request of `method` to
    /// `host` (its `Host` header, with the port if it names one) and
    /// `target` (its path and query), with `body`, which expires at
    /// `expiry`.
    ///
    /// # Errors
    ///
    /// When the chain or the signature does not encode.
    pub fn headers(
        &self,
        (method, host, target): (&Method, &str, &str),
        body: &[u8],
        expiry: Deadline,
    ) -> io::Result<HeaderMap> {
        let signature = self
            .session
            .sign(&signed((method, host, target), body, expiry)?);
        let mut chain = Vec::new();
        self.chain.encode(&mut chain)?;
        let mut signed = Vec::new();
        signature.encode(&mut signed)?;
        let mut headers = HeaderMap::new();
        for (name, value) in [
            (CHAIN, URL_SAFE_NO_PAD.encode(chain)),
            (SIGNATURE, URL_SAFE_NO_PAD.encode(signed)),
            (EXPIRY, expiry.millis().to_string()),
        ] {
            let value = HeaderValue::from_str(&value).map_err(io::Error::other)?;
            let _none = headers.insert(name, value);
        }
        Ok(headers)
    }
}

/// A request whose caller signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signing {
    sender: Principal,
    delivery: Delivery,
}

/// Why a request that names its caller is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Forged {
    /// A header is missing, or does not decode.
    #[error("the oleaph-chain, oleaph-signature and oleaph-expiry headers go together, and decode")]
    Malformed,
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

impl Signing {
    /// Who made the request of `method` to `uri` with `headers` and
    /// `body` at `now`, as `trust` checks: `None` when it names no one.
    ///
    /// # Errors
    ///
    /// As [`Forged`] says.
    pub(crate) fn of(
        (method, uri): (&Method, &Uri),
        headers: &HeaderMap,
        body: &[u8],
        (now, trust): (SystemTime, &Trust),
    ) -> Result<Option<Self>, Forged> {
        let given = [CHAIN, SIGNATURE, EXPIRY].map(|name| headers.get(name));
        let [chain, signature, expiry] = match given {
            [None, None, None] => return Ok(None),
            [Some(chain), Some(signature), Some(expiry)] => [chain, signature, expiry],
            _ => return Err(Forged::Malformed),
        };
        let chain =
            Chain::decode(&mut Reader::new(&decoded(chain)?)).map_err(|_| Forged::Malformed)?;
        let signature = Signature::decode(&mut Reader::new(&decoded(signature)?))
            .map_err(|_| Forged::Malformed)?;
        let expiry = expiry
            .to_str()
            .ok()
            .and_then(|expiry| expiry.parse().ok())
            .map(Deadline::new)
            .ok_or(Forged::Malformed)?;
        let at = Deadline::of(now);
        let latest = Deadline::of(now.checked_add(MOST_AHEAD).ok_or(Forged::Expiry)?);
        if expiry.has_passed(at) || latest.has_passed(expiry) {
            return Err(Forged::Expiry);
        }
        let nanos = at.millis().saturating_mul(1_000_000);
        let session = chain.session(nanos, trust).map_err(Forged::Broken)?;
        let target = uri.path_and_query().map_or("/", |target| target.as_str());
        let host = crate::hosted::host(uri, headers).unwrap_or_default();
        let message =
            signed((method, host, target), body, expiry).map_err(|_| Forged::Malformed)?;
        if !session.verify(&message, &signature) {
            return Err(Forged::Signature);
        }
        let sender = chain.sender();
        let delivery = Delivery::of(&named(&sender, message), expiry);
        Ok(Some(Self { sender, delivery }))
    }

    /// Who signed the request.
    pub(crate) const fn sender(&self) -> &Principal {
        &self.sender
    }

    /// `call` as the signer makes it: by the signer, and, when it is an
    /// update, delivered once, until the request expires.
    pub(crate) fn sign(self, call: Call, method: &Method) -> Call {
        let call = call.by(Caller::Principal(self.sender));
        if method == Method::GET {
            call
        } else {
            call.delivering(self.delivery)
        }
    }
}

/// The bytes the session key signs for a request of `method` to `host`
/// and `target` with `body`, which expires at `expiry`. The host names
/// the app as much as the path does, once apps are served at origins of
/// their own: a request signed for one app is not another's.
fn signed(
    (method, host, target): (&Method, &str, &str),
    body: &[u8],
    expiry: Deadline,
) -> io::Result<Vec<u8>> {
    let mut out = DOMAIN.to_vec();
    let host = host.to_ascii_lowercase();
    for part in [method.as_str(), &host, target] {
        let len = u32::try_from(part.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out.extend_from_slice(&Sha256::digest(body));
    out.extend_from_slice(&expiry.millis().to_le_bytes());
    Ok(out)
}

/// What names the signed request `message` of `sender`: the same
/// request of another caller is another one.
fn named(sender: &Principal, message: Vec<u8>) -> Vec<u8> {
    let sender = sender.as_bytes();
    let mut named =
        Vec::with_capacity(sender.len().saturating_add(1).saturating_add(message.len()));
    // A principal is at most 29 bytes long.
    named.push(u8::try_from(sender.len()).unwrap_or(u8::MAX));
    named.extend_from_slice(sender);
    named.extend(message);
    named
}

/// The bytes of a base64url header.
fn decoded(value: &HeaderValue) -> Result<Vec<u8>, Forged> {
    URL_SAFE_NO_PAD
        .decode(value.as_bytes())
        .map_err(|_| Forged::Malformed)
}
