//! Who made a request: the principal whose key signed it, or no one.
//!
//! See the crate's documentation for the headers that name a caller.

use std::borrow::Cow;
use std::io;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::Uri;
use hyper::header::{HOST, HeaderMap, HeaderName, HeaderValue};
use hyper::http::request::Parts;
use oleaph_codec::Reader;
use oleaph_crypto::{Broken, Chain, Principal, Root, Signature, SigningKey, Trust, Word};
use oleaph_edge::{host, target_of};
use oleaph_shard::SpaceId;
use oleaph_storage::{
    Call, Caller, Clock, Deadline, Delivery, Error, Face, Header, RequestHead, SignedRequest,
};
use oleaph_web::{Unasked, called_by, proven};

use crate::Apps;
use crate::asked::space_of;

/// The header that holds the caller's chain.
const CHAIN: HeaderName = HeaderName::from_static("oleaph-chain");
/// The header that holds the session key's signature.
const SIGNATURE: HeaderName = HeaderName::from_static("oleaph-signature");
/// The header that holds the moment the request expires.
const EXPIRY: HeaderName = HeaderName::from_static("oleaph-expiry");
/// The header that names the other headers the signature covers.
const COVERED: HeaderName = HeaderName::from_static("oleaph-headers");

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

    /// Whom it signs as.
    pub(crate) fn principal(&self) -> Principal {
        self.chain.sender()
    }

    /// The request of `head` with `body`, as the caller makes it.
    pub(crate) fn sign(&self, head: RequestHead, body: &[u8]) -> Result<SignedRequest, Error> {
        head.sign(body, self.chain.clone(), &self.session)
    }

    /// What proves that the caller asks for `head` with `body`: the chain and
    /// the signature, encoded.
    pub(crate) fn proof(&self, head: RequestHead, body: &[u8]) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let request = self.sign(head, body).map_err(io::Error::other)?;
        let (chain, signature) = request.into_proof();
        let (mut chained, mut signed) = (Vec::new(), Vec::new());
        chain.encode(&mut chained)?;
        signature.encode(&mut signed)?;
        Ok((chained, signed))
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
        request: (&hyper::Method, &str, &str),
        body: &[u8],
        expiry: Deadline,
    ) -> io::Result<HeaderMap> {
        self.covering(&HeaderMap::new(), request, body, expiry)
    }

    /// As [`Signer::headers`], of a request whose signature covers
    /// `covered`, headers it has, too: a Byzantine fault tolerant
    /// space shows an app's handler no others.
    ///
    /// # Errors
    ///
    /// As [`Signer::headers`].
    pub fn covering(
        &self,
        covered: &HeaderMap,
        (method, host, target): (&hyper::Method, &str, &str),
        body: &[u8],
        expiry: Deadline,
    ) -> io::Result<HeaderMap> {
        let names: Vec<&str> = covered.keys().map(HeaderName::as_str).collect();
        let head = RequestHead::new(
            (method.as_str(), host, target),
            valued(covered, covered.keys()),
            expiry,
        );
        let (chain, signature) = self.proof(head, body)?;
        let mut headers = HeaderMap::new();
        for (name, value) in [
            (CHAIN, URL_SAFE_NO_PAD.encode(chain)),
            (SIGNATURE, URL_SAFE_NO_PAD.encode(signature)),
            (EXPIRY, expiry.millis().to_string()),
            (COVERED, names.join(", ")),
        ] {
            if value.is_empty() {
                continue;
            }
            let value = HeaderValue::from_str(&value).map_err(io::Error::other)?;
            let _none = headers.insert(name, value);
        }
        Ok(headers)
    }
}

/// Each value `headers` holds of each of `names`, in turn.
pub(crate) fn valued<'name>(
    headers: &HeaderMap,
    names: impl IntoIterator<Item = &'name HeaderName>,
) -> Vec<Header> {
    let mut valued = Vec::new();
    for name in names {
        for value in headers.get_all(name) {
            valued.push((name.as_str().into(), value.as_bytes().to_vec()));
        }
    }
    valued
}

/// Who a server's shards believe about who made a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Witness {
    /// The node that took the request in, as a crash fault tolerant
    /// shard's replicas do.
    Node,
    /// The caller alone, whose signed request the call has to carry, as a
    /// Byzantine fault tolerant shard's members do.
    Caller,
}

/// A request whose caller signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signing {
    sender: Principal,
    request: SignedRequest,
    body: Vec<u8>,
    /// The space that takes the word of an app for who the sender is, if the
    /// request is under one.
    taken_by: Option<SpaceId>,
}

/// A request that the key at the end of its chain signed. Whom that speaks for an
/// app may have to say first.
#[derive(Debug)]
pub(crate) struct Proven(Signing);

/// Why a request that names its caller is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Forged {
    /// A header is missing, or does not decode.
    #[error("the oleaph-chain, oleaph-signature and oleaph-expiry headers go together, and decode")]
    Malformed,
    /// It names headers its signature covers that it lacks, or that it
    /// need not name.
    #[error("oleaph-headers names headers of the request, but for host and its own")]
    Covered,
    /// It does not speak for its caller.
    #[error("{0}")]
    Request(#[from] oleaph_storage::Forged),
}

/// What a request says of its caller, which its body has yet to prove.
#[derive(Debug)]
pub(crate) struct Claim(SignedRequest);

impl Claim {
    /// Whose the request of `method` to `uri` with `headers` says it is, if
    /// that can be `now`, as `trust` checks: `None` when it names no one.
    ///
    /// # Errors
    ///
    /// As [`Forged`] says.
    pub(crate) fn of(
        (method, uri): (&hyper::Method, &Uri),
        headers: &HeaderMap,
        (now, trust): (Deadline, &Trust),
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
            .map(Deadline::from_millis)
            .ok_or(Forged::Malformed)?;
        let host = host(uri, headers).unwrap_or_default();
        let head = RequestHead::new(
            (method.as_str(), host, target_of(uri)),
            covered(headers)?,
            expiry,
        );
        let request = SignedRequest::new(head, chain, signature);
        request.stands(Clock::Node(now), &hearing(&request, trust))?;
        Ok(Some(Self(request)))
    }

    /// The request, with `body`, once its signature fits, as `trust` checks at
    /// `now`.
    ///
    /// # Errors
    ///
    /// As [`Forged`] says.
    pub(crate) fn proven(
        self,
        body: &[u8],
        checking: (Deadline, &Trust),
    ) -> Result<Proven, Forged> {
        Proven::checked(self.0, body, checking)
    }
}

/// Why a request under the word of an app is refused that nobody here heard.
const UNHEARD: Forged = Forged::Request(oleaph_storage::Forged::Broken(Broken::Unheard));

/// `trust` to check the signature of `request` with, in the word of an app that
/// it may start at too: only [`Proven`] then tells whether the app gave it.
fn hearing<'t>(request: &SignedRequest, trust: &'t Trust) -> Cow<'t, Trust> {
    word_of(request).map_or(Cow::Borrowed(trust), |word| {
        Cow::Owned(trust.hearing(word.digest()))
    })
}

/// The word of an app that `request` is under, if it is under one.
fn word_of(request: &SignedRequest) -> Option<&Word> {
    if let Root::Word(word) = request.chain().root() {
        Some(word)
    } else {
        None
    }
}

impl Proven {
    /// `request` with `body`, if its signature fits now, as `trust` checks.
    pub(crate) fn checked(
        request: SignedRequest,
        body: &[u8],
        (now, trust): (Deadline, &Trust),
    ) -> Result<Self, Forged> {
        let sender = request.verify(body, Clock::Node(now), &hearing(&request, trust))?;
        Ok(Self(Signing {
            sender,
            request,
            body: body.to_vec(),
            taken_by: None,
        }))
    }

    /// Who signed the request, which is to no space: no app's word counts.
    fn alone(self) -> Result<Signing, Forged> {
        if self.0.word().is_some() {
            return Err(UNHEARD);
        }
        Ok(self.0)
    }

    /// Who signed the request to `uri` with `headers`, if the space that it is to
    /// takes the word it may be under.
    pub(crate) async fn to(
        self,
        apps: &impl Apps,
        (uri, headers): (&Uri, &HeaderMap),
    ) -> Result<Signing, Forged> {
        if self.0.word().is_none() {
            return Ok(self.0);
        }
        let space = space_of(apps, uri, headers).await.ok_or(UNHEARD)?;
        self.on(apps, space).await
    }

    /// Who signed the request, which is to `space`, if that takes the word it may
    /// be under.
    pub(crate) async fn on(self, apps: &impl Apps, space: SpaceId) -> Result<Signing, Forged> {
        let Some(word) = self.0.word() else {
            return Ok(self.0);
        };
        if !apps.heard(space, word).await {
            return Err(UNHEARD);
        }
        Ok(Signing {
            taken_by: Some(space),
            ..self.0
        })
    }
}

impl Signing {
    /// The word of an app that the request is under, if it is under one.
    fn word(&self) -> Option<&Word> {
        word_of(&self.request)
    }

    /// Whether the app whose word it is under, if it is under one, still says
    /// so, and the space still takes it.
    pub(crate) async fn is_heard(&self, apps: &impl Apps) -> bool {
        match (self.word(), self.taken_by) {
            (Some(word), Some(space)) => apps.heard(space, word).await,
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    /// Who signed the request.
    pub(crate) const fn sender(&self) -> &Principal {
        &self.sender
    }

    /// Whether its signature still counts, as `trust` checks at `now`.
    pub(crate) fn stands(&self, (now, trust): (Deadline, &Trust)) -> bool {
        let trust = hearing(&self.request, trust);
        self.request.stands(Clock::Node(now), &trust).is_ok()
    }

    /// Who signed the request, and what tells it from all others.
    ///
    /// # Errors
    ///
    /// When a part of the request is too long to encode.
    pub(crate) fn identity(&self) -> Result<(Principal, Delivery), Unasked> {
        let identity = self.request.identity(&self.body);
        identity.map_err(|_| Unasked::Malformed)
    }

    /// `call`, which the node made of the request to the space called
    /// `space`, whose app meets the web as `face`, as the signer makes
    /// it: by the signer, and, when it is an update, delivered once, until
    /// the request expires. Where `witness` says that only the caller is
    /// believed, it is the call every member makes of the request.
    ///
    /// # Errors
    ///
    /// As [`proven`].
    pub(crate) fn sign(
        self,
        call: Call,
        (space, face): (&str, Face),
        witness: Witness,
    ) -> Result<Call, Unasked> {
        match (witness, call.shown()) {
            (Witness::Caller, Some(shown)) => {
                proven(self.request, &self.body, (space, &shown), face)
            }
            (Witness::Node | Witness::Caller, _) => {
                called_by(&self.request, &self.body, call).map_err(|_| Unasked::Malformed)
            }
        }
    }
}

/// Whether the header `name` is one that names a request's caller.
pub(crate) fn is_of_signature(name: &HeaderName) -> bool {
    [CHAIN, SIGNATURE, EXPIRY, COVERED].contains(name)
}

/// Takes those from `headers`.
pub(crate) fn unsign(headers: &mut HeaderMap) {
    for name in [CHAIN, SIGNATURE, EXPIRY, COVERED] {
        let _gone = headers.remove(name);
    }
}

/// `call`, which only reads, made by `signer`, if there is one.
pub(crate) fn by(call: Call, signer: Option<&Principal>) -> Call {
    match signer {
        Some(signer) => call.by(Caller::Principal(*signer)),
        None => call,
    }
}

/// Who signed the request of `parts` with `body`, as `trust` checks at
/// `now`: `None` when nobody did.
///
/// It is for what is no app but takes requests signed as those to one, such as a
/// node's console. No app's word counts there for who someone is.
///
/// # Errors
///
/// As [`Forged`] says.
pub fn caller(
    parts: &Parts,
    body: &[u8],
    checking: (Deadline, &Trust),
) -> Result<Option<Principal>, Forged> {
    let asked = (&parts.method, &parts.uri);
    let Some(claim) = Claim::of(asked, &parts.headers, checking)? else {
        return Ok(None);
    };
    let signing = claim.proven(body, checking)?.alone()?;
    Ok(Some(signing.sender))
}

/// The headers the signature of a request with `headers` covers, as
/// [`COVERED`] names them.
fn covered(headers: &HeaderMap) -> Result<Vec<Header>, Forged> {
    let Some(names) = headers.get(COVERED) else {
        return Ok(Vec::new());
    };
    let mut covered: Vec<HeaderName> = Vec::new();
    for name in names.to_str().map_err(|_| Forged::Covered)?.split(',') {
        let name: HeaderName = name.trim().parse().map_err(|_| Forged::Covered)?;
        // The host is always covered, and these say how it is signed.
        let apart = [HOST, CHAIN, SIGNATURE, EXPIRY, COVERED].contains(&name);
        if apart || covered.contains(&name) || !headers.contains_key(&name) {
            return Err(Forged::Covered);
        }
        covered.push(name);
    }
    Ok(valued(headers, &covered))
}

/// The bytes of a base64url header.
fn decoded(value: &HeaderValue) -> Result<Vec<u8>, Forged> {
    URL_SAFE_NO_PAD
        .decode(value.as_bytes())
        .map_err(|_| Forged::Malformed)
}
