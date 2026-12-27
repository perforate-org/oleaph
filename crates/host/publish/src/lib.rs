//! Oleaph DB's entrance for the jobs of CI services, which put versions of
//! apps over HTTPS, by the tokens their services sign for them.
//!
//! A controller of a space enrols a job as a publisher of an app, which gives
//! it a number, and the job then asks:
//!
//! ```text
//! GET  /_publish/<space>/<publisher>
//! POST /_publish/<space>/<publisher>?right=<live|candidate>&turn=<turn>&body=<hash>&files=<hash>
//! ```
//!
//! The `GET` answers `{"app": "shop", "turn": 3}`: the app whose versions the
//! publisher puts, and how often its live version has changed. The job then
//! has its service sign a token whose audience is the hash of all it is to
//! ask for ([`oleaph_jobs::Ask::audience`]), which is what the `POST` says:
//! the publisher, whether the version goes live or waits to be tried, the
//! turn it follows, the hash of the app (`body`), and that of the list of its
//! files (`files`), 64 hexadecimal digits each. It sends the token as
//! `authorization: Bearer <token>`, and as the body the version
//! ([`Consignment::to_bytes`]). The answer is JSON:
//!
//! ```text
//! 200 {"placed": "live"} or {"placed": "candidate"}
//! 202 {"lacking": ["<digest>", ...]}
//! ```
//!
//! `202` names the parts of the app that the cluster has none of: the job
//! asks the same again, with them. The same token does, for a quarter of an
//! hour, and asking again once the version is in place changes nothing.
//! Whatever else it answers says why, as text:
//!
//! | Status | Why |
//! |--------|-----|
//! | 400 | the request is not of the form above |
//! | 401 | there is no token, it is not believed, or it holds no more |
//! | 403 | the publisher may not do that, or the token is for something else |
//! | 404 | the space has no such publisher, or its apps are its own shards' to install |
//! | 405 | another method |
//! | 408 | the body stopped coming |
//! | 409 | the live version changed since the turn that the job named, or there is no app yet to try a version of |
//! | 413 | the body is longer than any version |
//! | 422 | the space takes no such version |
//! | 502 | the CI service does not list its keys |
//! | 503 | the cluster could not be asked |
//!
//! The node that is asked checks the token by the keys that its service
//! lists, before it reads the body. The meta shard's leader takes its word
//! for that, as the nodes of a crash fault tolerant space are one operator's.

mod answer;
mod keys;

use std::future::Future;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Body, Bytes};
use hyper::header::AUTHORIZATION;
use hyper::http::request::Parts;
use hyper::{Method, Request, Response, StatusCode};
use oleaph_crypto::from_hex;
use oleaph_jobs::{Ask, Contents, PublisherId, Right, Token, Unvouched};
use oleaph_meta::{Admission, Consignment, MetaError, Publication, Published, SpaceName, Standing};
use oleaph_storage::Debut;

use crate::answer::Answer;
use crate::keys::Keys;
pub use crate::keys::{Pages, Web};

/// What the paths begin with that are asked of this.
pub const PATH: &str = "/_publish/";

/// The most bytes a request may bring: [`oleaph_storage::Sizes::MOST`] lets
/// no app have as many.
const LONGEST: usize = 128 << 20;

/// How long a body may stop coming.
const PATIENCE: Duration = Duration::from_secs(60);

/// The records of the publishers, as the meta shard keeps them.
pub trait Ledger: Send + Sync + 'static {
    /// The publisher with the number `id` of the space called `space` as it
    /// stands, if it is one.
    fn standing(
        &self,
        space: SpaceName,
        id: PublisherId,
    ) -> impl Future<Output = Result<Option<Standing>, MetaError>> + Send;

    /// Puts the version that `publication` brings in place.
    fn publish(
        &self,
        space: SpaceName,
        publication: Publication,
    ) -> impl Future<Output = Result<Published, MetaError>> + Send;
}

/// Answers the jobs that ask to put versions of apps.
#[derive(Debug)]
pub struct Intake<L, P> {
    ledger: L,
    keys: Keys<P>,
}

impl<L: Ledger, P: Pages> Intake<L, P> {
    /// What `ledger` records of publishers goes, and what their services list
    /// at the `pages` they name.
    #[must_use]
    pub fn new(ledger: L, pages: P) -> Self {
        Self {
            ledger,
            keys: Keys::listed_in(pages),
        }
    }

    /// The response to `request`, whose path begins with [`PATH`].
    pub async fn answer<B>(&self, request: Request<B>) -> Response<Full<Bytes>>
    where
        B: Body<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>> + Send + Unpin,
    {
        let (parts, body) = request.into_parts();
        self.answered(&parts, body)
            .await
            .unwrap_or_else(|refused| refused)
            .into_response()
    }

    async fn answered<B>(&self, parts: &Parts, body: B) -> Result<Answer, Answer>
    where
        B: Body<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>> + Send + Unpin,
    {
        let (space, id) = addressed(parts.uri.path()).ok_or_else(Answer::elsewhere)?;
        if parts.method != Method::GET && parts.method != Method::POST {
            return Err(Answer::why(
                StatusCode::METHOD_NOT_ALLOWED,
                "ask with GET or POST",
            ));
        }
        let standing = self.ledger.standing(space.clone(), id).await;
        let standing = standing.map_err(|error| Answer::unasked(&error))?;
        let standing = standing.ok_or_else(Answer::elsewhere)?;
        if parts.method == Method::GET {
            return Ok(Answer::standing(&standing));
        }
        let wish = Wish::of(parts.uri.query().unwrap_or_default());
        let wish = wish.ok_or_else(|| {
            let form = "ask with ?right=<live|candidate>&turn=<turn>&body=<hash>&files=<hash>";
            Answer::why(StatusCode::BAD_REQUEST, form)
        })?;
        // Before what may be a hundred megabytes are read for nothing.
        let admission = self.admitted(parts, &standing, &wish.ask(id)).await?;
        let consignment = Consignment::from_bytes(&whole(body).await?).map_err(|_| {
            Answer::why(StatusCode::BAD_REQUEST, "the body is no version of an app")
        })?;
        let publication = admission.brings(consignment);
        let publication = publication.map_err(|error| Answer::why(StatusCode::FORBIDDEN, error))?;
        let came = self.ledger.publish(space, publication).await;
        let came = came.map_err(|error| Answer::unasked(&error))?;
        Ok(Answer::published(&came, wish.debut))
    }

    /// That the job whose token a request brings, with `parts`, may have what
    /// it asks by `ask`, as the publisher that is `standing`.
    async fn admitted(
        &self,
        parts: &Parts,
        standing: &Standing,
        ask: &Ask,
    ) -> Result<Admission, Answer> {
        let distrusted = |why: &dyn std::fmt::Display| Answer::why(StatusCode::UNAUTHORIZED, why);
        let token = bearer(parts).ok_or_else(|| distrusted(&"there is no token"))?;
        let token = Token::read(token).map_err(|error| distrusted(&error))?;
        let publisher = standing.enrolment().publisher();
        let vouched = publisher.vouched(&token, &self.keys).await;
        let vouched = vouched.map_err(|error| match error {
            Unvouched::Unlisted(why) => Answer::why(StatusCode::BAD_GATEWAY, why),
            other @ (Unvouched::Unnamed | Unvouched::Untrusted(_) | _) => distrusted(&other),
        })?;
        let admission = Admission::of(standing.enrolment(), ask, &vouched);
        admission.map_err(|error| Answer::why(StatusCode::FORBIDDEN, error))
    }
}

/// The space and the publisher that `path` names.
fn addressed(path: &str) -> Option<(SpaceName, PublisherId)> {
    let (space, id) = path.strip_prefix(PATH)?.split_once('/')?;
    Some((space.parse().ok()?, id.parse().ok()?))
}

/// The token that a request brings.
fn bearer(parts: &Parts) -> Option<&str> {
    let said = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = said.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token)
}

/// What the query of a request says of what a job asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wish {
    debut: Debut,
    turn: u64,
    /// What the version is made of.
    contents: Contents,
}

impl Wish {
    /// That of `query`, which names each part once.
    fn of(query: &str) -> Option<Self> {
        let (mut debut, mut turn) = (None, None);
        let (mut body, mut files) = (None, None);
        let hash = |said| <[u8; 32]>::try_from(from_hex(said)?).ok();
        for field in query.split('&') {
            let twice = match field.split_once('=')? {
                ("right", "live") => debut.replace(Debut::Live).is_some(),
                ("right", "candidate") => debut.replace(Debut::Trial).is_some(),
                ("turn", said) => turn.replace(said.parse().ok()?).is_some(),
                ("body", said) => body.replace(hash(said)?).is_some(),
                ("files", said) => files.replace(hash(said)?).is_some(),
                _ => return None,
            };
            if twice {
                return None;
            }
        }
        Some(Self {
            debut: debut?,
            turn: turn?,
            contents: Contents::new(body?, files?),
        })
    }

    const fn right(self) -> Right {
        match self.debut {
            Debut::Live => Right::Live,
            Debut::Trial => Right::Candidate,
        }
    }

    /// All that the publisher `id` asks for by this.
    const fn ask(self, id: PublisherId) -> Ask {
        Ask::new(id, self.right(), self.contents, self.turn)
    }
}

/// The bytes of `body`, or the answer to one that is too long or stops
/// coming.
async fn whole<B>(body: B) -> Result<Vec<u8>, Answer>
where
    B: Body<Data = Bytes, Error: Into<Box<dyn std::error::Error + Send + Sync>>> + Unpin,
{
    let mut body = Limited::new(body, LONGEST);
    let mut whole = Vec::new();
    loop {
        let more = tokio::time::timeout(PATIENCE, body.frame()).await;
        let more =
            more.map_err(|_| Answer::why(StatusCode::REQUEST_TIMEOUT, "the body stopped coming"))?;
        match more {
            None => return Ok(whole),
            Some(Ok(frame)) => {
                // Trailers say nothing here.
                if let Ok(bytes) = frame.into_data() {
                    whole.extend_from_slice(&bytes);
                }
            }
            Some(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
                let why = "the body is longer than any version of an app";
                return Err(Answer::why(StatusCode::PAYLOAD_TOO_LARGE, why));
            }
            Some(Err(_)) => {
                let why = "the body broke off";
                return Err(Answer::why(StatusCode::BAD_REQUEST, why));
            }
        }
    }
}

#[cfg(test)]
mod tests;
