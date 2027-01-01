//! Oleaph DB's entrance for the jobs of CI services, which put versions of
//! apps over HTTPS, by the tokens their services sign for them.
//!
//! A controller of a space enrols a job as a publisher of an app, which gives
//! it a number, and the job then asks:
//!
//! ```text
//! GET  /_publish/<space>/<publisher>
//! GET  /_publish/<space>/<publisher>/live
//! POST /_publish/<space>/<publisher>?<ask>
//! POST /_publish/<space>/<publisher>/files?<ask>
//! GET  /_publish/<space>/<publisher>/files/<name>?<ask>
//! PUT  /_publish/<space>/<publisher>/files/<key>?<ask>
//! ```
//!
//! The first answers `{"app": "shop", "turn": 3, "bucket": "site"}`: the app
//! whose versions the publisher puts, how often its live version has changed,
//! and the bucket that its files go to, or `null`. The job then has its
//! service sign a token whose audience is the hash of all it is to ask for
//! ([`oleaph_jobs::Ask::audience`]), and all else that it sends says the same
//! after the question mark, and brings the token as `authorization: Bearer
//! <token>`:
//!
//! ```text
//! right=<live|candidate|pr-<number>|close-<number>>&turn=<turn>&body=<hash>&files=<hash>[&plan=<plan>]
//! ```
//!
//! That is whether the version goes live or waits to be tried, the turn it
//! follows, the hash of the app, and that of the list of its files, 64
//! hexadecimal digits each. With a plan, which `live` alone may have, some people
//! get the version before everybody does, by the steps that it says
//! ([`oleaph_rollout::Plan`]): its text in hexadecimal digits, for its commas
//! and spaces. The version then comes as one to be tried. With `pr-12` the version goes to the app that
//! stands in for the publisher's for the pull request 12, `shop-pr-12`
//! ([`oleaph_storage::AppName::stand_in`]), which has data of its own, and for which `turn`
//! says nothing. `close-12` removes that app with its data: the hashes are
//! zeros, and the `POST` brings nothing.
//!
//! The second is for a job that builds the live version again. It needs no token, and answers
//! `{"turn": 3, "built": {"go": "go1.27.5", "sdk": "v0.3.1", "commit": "72e1…"}, "kept":
//! ["3fa85f64a1b2", ...]}`: what that version says it was built with and from
//! ([`oleaph_makings::Makings`]), or `null`, and the versions that the space keeps of the
//! app, tried ones and those before too.
//!
//! If the version has files, they go first:
//!
//! 1. The `POST` to `files` brings their list, [`oleaph_deploy::Contents`] as
//!    JSON, of just the bytes that the hash is of. The bucket notes that they are the
//!    version's, and the answer is `{"there": ["<key>", ...], "before":
//!    [...]}`: which of them are there, in which forms, and what files the
//!    versions before have.
//! 2. A `PUT` brings one that is not, or a smaller form of one that is there.
//!    Nothing else is taken than what its key says. The `GET` gives one back,
//!    for the job to tell what changed since.
//!
//! The `POST` of the version brings [`Consignment::to_bytes`]. Its answer is
//! JSON:
//!
//! ```text
//! 200 {"done": "live"}, or whatever else the right was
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
//! | 403 | the publisher may not do that, or the token is for something else, or the committee of the space does not take it |
//! | 404 | the space has no such publisher, or its apps are its own shards' to install; or there is no such file |
//! | 405 | another method |
//! | 408 | the body stopped coming |
//! | 409 | the live version changed since the turn that the job named, or there is no app yet to try a version of; or the app has as many stand-ins as it may, or another app has the name of one; or the file that a form is of is not there; or the version cannot run on the data that the app keeps |
//! | 413 | the body is longer than any version |
//! | 422 | the space takes no such version, or the file is not what its key says |
//! | 502 | the CI service does not list its keys |
//! | 503 | the cluster could not be asked |
//!
//! The node that is asked checks the token by the keys that its service
//! lists, before it reads the body. The meta shard's leader takes its word
//! for that, as the nodes of a crash fault tolerant space are one operator's.
//! The members of a Byzantine fault tolerant one do not: the node passes the
//! token on ([`Warrant`]), and each checks it for itself.

mod answer;
mod courier;
mod files;
mod keys;
mod ledger;

use std::fmt::Display;
use std::time::{Duration, SystemTime};

use http_body_util::Full;
use hyper::body::{Body, Bytes};
use hyper::header::AUTHORIZATION;
use hyper::http::request::Parts;
use hyper::{Method, Request, Response, StatusCode};
use oleaph_crypto::{InvalidResistantKey, ResistantKey, from_hex, to_hex};
use oleaph_doors::Load;
use oleaph_edge::{Arriving, Asker};
use oleaph_jobs::{Ask, Contents, PublisherId, Right, Token, Unvouched};
use oleaph_meta::{Admission, Consignment, SpaceName, Standing};
use oleaph_rollout::Plan;
use oleaph_storage::{Debut, Editions};

use crate::answer::Answer;
pub use crate::courier::{Courier, Line, Live, Pass, Spread, Unsent, Wanted};
use crate::files::Files;
pub use crate::keys::{Keys, Pages, Unlisted, Web};
pub use crate::ledger::{Came, Ledger, Running, Unpublished, Warrant};

/// What the paths begin with that are asked of this.
pub const PATH: &str = "/_publish/";

/// The header by which a machine with a key of its own shows that, next to the
/// token that it signed: both in one would be longer than some proxies take.
const KEY: &str = "oleaph-key";

/// The most bytes a request may bring: [`oleaph_storage::Sizes::MOST`] lets
/// no app have as many.
const LONGEST: usize = 128 << 20;

/// How often the shards are looked at for a version that is being put in place,
/// and how long after a look the next one is: for five seconds.
const LOOKS: u32 = 50;
const APART: Duration = Duration::from_millis(100);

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
    pub async fn answer<B>(&self, request: Request<Arriving<B>>) -> Response<Full<Bytes>>
    where
        B: Body<Data = Bytes, Error: Send> + Send + Unpin,
    {
        let (parts, body) = request.into_parts();
        self.answered(&parts, body)
            .await
            .unwrap_or_else(|refused| refused)
            .into_response()
    }

    async fn answered<B>(&self, parts: &Parts, body: Arriving<B>) -> Result<Answer, Answer>
    where
        B: Body<Data = Bytes, Error: Send> + Send + Unpin,
    {
        let (space, id, asked) = addressed(parts).ok_or_else(Answer::elsewhere)??;
        let standing = self.ledger.standing(&space, id).await;
        let standing = standing.map_err(|error| Answer::unasked(&error))?;
        let standing = standing.ok_or_else(Answer::elsewhere)?;
        let asked = match asked {
            Asked::Standing => return Ok(Answer::standing(&standing)),
            Asked::Live => return self.live(&space, id).await,
            Asked::Version => None,
            Asked::Files(asked) => Some(asked),
        };
        let wish = Wish::of(parts.uri.query().unwrap_or_default());
        let wish = wish.ok_or_else(|| {
            let form = "ask with ?right=<live|candidate|pr-<number>|close-<number>>&turn=<turn>\
                        &body=<hash>&files=<hash>, and &plan=<plan> for a live one";
            Answer::why(StatusCode::BAD_REQUEST, form)
        })?;
        // Before what may be a hundred megabytes are read for nothing.
        let warrant = shown(parts, wish.ask(id))?;
        let from = Asker::of(&parts.extensions);
        let admission = self.admitted(from, &standing, &warrant).await?;
        if let Some(asked) = asked {
            if !admission.holds_at(SystemTime::now()) {
                return Err(Answer::expired());
            }
            let debut = wish.debut().ok_or_else(|| {
                let why = "there are no files to what is removed";
                Answer::why(StatusCode::BAD_REQUEST, why)
            })?;
            let enrolment = standing.enrolment();
            let app = enrolment
                .app_for(wish.right)
                .ok_or_else(Answer::elsewhere)?;
            let of = (&space, enrolment, &app);
            let files = Files::new(&self.ledger, of, (wish.contents, debut));
            return files.answered(asked, body).await;
        }
        let publication = if wish.debut().is_none() {
            admission.closes()
        } else {
            let (body, _load) = whole(body).await?;
            let consignment = Consignment::from_bytes(&body).map_err(|_| {
                Answer::why(StatusCode::BAD_REQUEST, "the body is no version of an app")
            })?;
            admission.brings(consignment)
        };
        let publication = publication.map_err(|error| Answer::why(StatusCode::FORBIDDEN, error))?;
        let came = self.ledger.publish(&space, publication, warrant).await;
        let came = came.map_err(|error| Answer::unasked(&error))?;
        Ok(Answer::published(&came, wish.right))
    }

    /// What the live version was built with and from of the app whose publisher
    /// is called `id`, and which versions there are. Whoever knows the publisher's number reads the repository
    /// that says it, and knows as much.
    ///
    /// A version that was only just recorded is not on the space's shards yet: they are
    /// asked again until it is, so that nobody takes the one before for it.
    async fn live(&self, space: &SpaceName, id: PublisherId) -> Result<Answer, Answer> {
        let unasked = |error| Answer::unasked(&error);
        for _look in 0..LOOKS {
            let standing = self.ledger.standing(space, id).await.map_err(unasked)?;
            let standing = standing.ok_or_else(Answer::elsewhere)?;
            let app = standing.enrolment().app();
            let running = self.ledger.running(space, app).await.map_err(unasked)?;
            let kept = self.ledger.editions(space, app).await.map_err(unasked)?;
            let live = running.as_ref().map(Running::digest);
            let is_kept = live.is_none_or(|live| {
                let mut kept = kept.iter().flat_map(Editions::all);
                kept.any(|digest| digest == live)
            });
            if is_kept && standing.live().is_none_or(|wanted| live == Some(wanted)) {
                let built = running.and_then(Running::into_makings);
                return Ok(Answer::live(&standing, built.as_ref(), kept.as_ref()));
            }
            tokio::time::sleep(APART).await;
        }
        let why = "the live version is still being put in place";
        Err(Answer::why(StatusCode::SERVICE_UNAVAILABLE, why))
    }

    /// That the job which asks as `from` and showed `warrant` may have what it asks by
    /// that, as the publisher that is `standing`.
    async fn admitted(
        &self,
        from: Asker,
        standing: &Standing,
        warrant: &Warrant,
    ) -> Result<Admission, Answer> {
        let token = Token::read(warrant.token()).map_err(|error| failed(from, &error))?;
        let publisher = standing.enrolment().publisher();
        let vouched = publisher.vouched(&token, &self.keys, warrant.key()).await;
        let vouched = vouched.map_err(|error| match error {
            Unvouched::Unlisted(why) => Answer::why(StatusCode::BAD_GATEWAY, why),
            other @ (Unvouched::Unnamed | Unvouched::Keyless | Unvouched::Untrusted(_) | _) => {
                failed(from, &other)
            }
        })?;
        let admission = Admission::of(standing.enrolment(), warrant.ask(), &vouched);
        admission.map_err(|error| Answer::why(StatusCode::FORBIDDEN, error))
    }
}

/// What a request asks a publisher's path for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// How the publisher stands.
    Standing,
    /// What the live version was built with and from.
    Live,
    /// To put a version.
    Version,
    /// Something of the version's files.
    Files(files::Asked),
}

/// The space and the publisher that the path of a request with `parts` names,
/// if it names any, and what it asks for, or the answer to one that asks for
/// nothing there.
fn addressed(parts: &Parts) -> Option<Result<(SpaceName, PublisherId, Asked), Answer>> {
    let path = parts.uri.path().strip_prefix(PATH)?;
    let mut steps = path.splitn(4, '/');
    let space = steps.next()?.parse().ok()?;
    let id = steps.next()?.parse().ok()?;
    let asked = match (steps.next(), steps.next()) {
        (None, _) => match parts.method {
            Method::GET => Some(Asked::Standing),
            Method::POST => Some(Asked::Version),
            _ => None,
        },
        (Some("files"), key) => {
            let key = key.map(str::parse).transpose().ok()?;
            files::Asked::of(&parts.method, key).map(Asked::Files)
        }
        (Some("live"), None) => (parts.method == Method::GET).then_some(Asked::Live),
        (Some(_), _) => return None,
    };
    let refused = || Answer::why(StatusCode::METHOD_NOT_ALLOWED, "ask with another method");
    Some(asked.ok_or_else(refused).map(|asked| (space, id, asked)))
}

/// The token that a request brings.
fn bearer(parts: &Parts) -> Option<&str> {
    let said = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = said.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token)
}

/// The answer to `asker`, whose token is not believed for the reason `why`: it
/// is on record that it showed one that did not hold.
fn failed(asker: Asker, why: &dyn Display) -> Answer {
    asker.failed();
    Answer::distrusted(why)
}

/// What the job that sent a request with `parts` shows for what it asks by
/// `ask`.
fn shown(parts: &Parts, ask: Ask) -> Result<Warrant, Answer> {
    let token = bearer(parts).ok_or_else(|| Answer::distrusted(&"there is no token"))?;
    let key = key(parts).map_err(|error| failed(Asker::of(&parts.extensions), &error))?;
    Ok(Warrant::new(token.to_owned(), key, ask))
}

/// The key that a request shows, if it shows any.
fn key(parts: &Parts) -> Result<Option<ResistantKey>, InvalidResistantKey> {
    let said = parts.headers.get(KEY);
    let said = said.map(|said| said.to_str().unwrap_or_default().parse());
    said.transpose()
}

/// What the query of a request says of what a job asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wish {
    right: Right,
    turn: u64,
    /// What the version is made of.
    contents: Contents,
    /// The steps by which it goes live, if some people are to get it first.
    plan: Option<Plan>,
}

impl Wish {
    /// That of `query`, which names each part once.
    fn of(query: &str) -> Option<Self> {
        let (mut right, mut turn) = (None, None);
        let (mut body, mut files, mut plan) = (None, None, None);
        let hash = |said| <[u8; 32]>::try_from(from_hex(said)?).ok();
        for field in query.split('&') {
            let twice = match field.split_once('=')? {
                ("right", said) => right.replace(said.parse().ok()?).is_some(),
                ("turn", said) => turn.replace(said.parse().ok()?).is_some(),
                ("body", said) => body.replace(hash(said)?).is_some(),
                ("files", said) => files.replace(hash(said)?).is_some(),
                ("plan", said) => plan.replace(planned(said)?).is_some(),
                _ => return None,
            };
            if twice {
                return None;
            }
        }
        let right = right?;
        if plan.is_some() && right != Right::Live {
            return None;
        }
        Some(Self {
            right,
            turn: turn?,
            contents: Contents::new(body?, files?),
            plan,
        })
    }

    /// How the version is to come, if it is one that is asked for.
    const fn debut(&self) -> Option<Debut> {
        match self.right {
            Right::Live if self.plan.is_some() => Some(Debut::Trial),
            Right::Live | Right::PullRequest(_) => Some(Debut::Live),
            Right::Candidate => Some(Debut::Trial),
            Right::Closing(_) | _ => None,
        }
    }

    /// As the query of a request says it.
    fn query(&self) -> String {
        let [body, files] = [self.contents.body(), self.contents.files()].map(|hash| to_hex(hash));
        let (right, turn) = (self.right, self.turn);
        let plan = self.plan.as_ref().map(|plan| {
            let plan = to_hex(plan.to_string().as_bytes());
            format!("&plan={plan}")
        });
        let plan = plan.unwrap_or_default();
        format!("right={right}&turn={turn}&body={body}&files={files}{plan}")
    }

    /// All that the publisher `id` asks for by this.
    fn ask(&self, id: PublisherId) -> Ask {
        let plan = self.plan.as_ref().map(Plan::to_string);
        let ask = Ask::new(id, self.right, self.contents, self.turn);
        ask.by(plan.unwrap_or_default())
    }
}

/// The plan whose text `said` has in hexadecimal digits.
fn planned(said: &str) -> Option<Plan> {
    String::from_utf8(from_hex(said)?).ok()?.parse().ok()
}

/// The bytes of `body`, and what counts them for as long as they are held, or
/// the answer to one that is too long or stops coming.
async fn whole<B>(body: Arriving<B>) -> Result<(Vec<u8>, Load), Answer>
where
    B: Body<Data = Bytes> + Unpin,
{
    let whole = body.whole(LONGEST).await;
    whole.map_err(|unread| Answer::why(unread.status(), unread))
}

#[cfg(test)]
mod tests;
