//! The job's side: it puts what its build left at a node.

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::io;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use hyper::body::Bytes;
use hyper::header::AUTHORIZATION;
use hyper::{Method, Request, Response, StatusCode};
use oleaph_data::Format;
use oleaph_deploy::{
    Built, Deployed, Destination, Families, FileName, Misplaced, Unbuilt, Version, deploy,
};
use oleaph_fetch::Fetcher;
use oleaph_jobs::{Ask, Contents, Errand, Machine, PublisherId, Right};
use oleaph_makings::Makings;
use oleaph_meta::{Consignment, SpaceName};
use oleaph_objects::ObjectKey;
use oleaph_rollout::Plan;
use oleaph_storage::{AppName, Debut, Digest, Edition, Editions, Lacked};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;

use crate::{KEY, PATH, Wish};

/// The most bytes of a node's answer: a file, or which files there are.
const MOST: usize = 256 << 20;

/// What sends requests to servers.
pub trait Line: Sync {
    /// What the server answers `request`, all of it. It may be sent again if
    /// it fails for a reason that may pass.
    ///
    /// # Errors
    ///
    /// When it cannot be reached.
    fn send(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = io::Result<Response<Vec<u8>>>> + Send;
}

impl Line for Arc<Fetcher> {
    async fn send(&self, request: Request<Bytes>) -> io::Result<Response<Vec<u8>>> {
        let fetcher = Self::clone(self);
        let asking = move || fetcher.ask(|| Ok(request.clone()));
        tokio::task::spawn_blocking(asking)
            .await
            .map_err(io::Error::other)?
    }
}

/// How a job comes by the tokens it brings.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pass {
    /// It asks GitHub for each.
    Errand(Errand),
    /// Its service made one before it started, as GitLab does, for the
    /// audience that [`Courier::ask`] told of.
    Token(String),
    /// It signs each itself, with a key of its own.
    Machine(Box<Machine>),
}

/// Where a job finds the token that its service made before it started.
const TOKEN: &str = "OLEAPH_TOKEN";
/// Where a job of GitHub Actions finds where to ask for tokens, and the secret
/// to ask with.
const ERRAND: [&str; 2] = [
    "ACTIONS_ID_TOKEN_REQUEST_URL",
    "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
];

impl Pass {
    /// What a job has to show, by what `variable` says of its environment: the
    /// token in `OLEAPH_TOKEN`, or else what GitHub Actions gives one with
    /// `permissions: id-token: write`.
    #[must_use]
    pub fn told(variable: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let told = |name| variable(name).filter(|said| !said.is_empty());
        if let Some(token) = told(TOKEN) {
            return Some(Self::Token(token));
        }
        let [url, secret] = ERRAND.map(told);
        Errand::new(url?, secret?).map(Self::Errand)
    }
}

impl fmt::Debug for Pass {
    /// Without a token, which would end up in the job's log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Errand(errand) => f.debug_tuple("Errand").field(errand).finish(),
            Self::Token(_) => f.debug_tuple("Token").finish_non_exhaustive(),
            Self::Machine(machine) => f
                .debug_tuple("Machine")
                .field(&machine.principal())
                .finish(),
        }
    }
}

/// Why a version was not put in place.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unsent {
    /// The folder is not one that a build left.
    #[error(transparent)]
    Unbuilt(#[from] Unbuilt),
    /// A server could not be reached.
    #[error("{0} could not be asked: {1}")]
    Unreached(&'static str, #[source] io::Error),
    /// The machine has no random bytes to tell its tokens apart by.
    #[error("no token can be signed: {0}")]
    Unsigned(#[source] io::Error),
    /// The node, or the service that was asked for a token, refused.
    #[error("{0} answered {1}: {2}")]
    Refused(&'static str, StatusCode, String),
    /// It answered something else than this reads.
    #[error("{0} answered something else")]
    Unread(&'static str),
    /// The publisher is of another app.
    #[error("the publisher is of the app {0}")]
    Other(AppName),
    /// It is too long for its name and a pull request's number to be one.
    #[error("{0} is too long a name for a pull request's app to begin with")]
    Long(AppName),
    /// The files are for a bucket that the publisher was not given.
    #[error("{0}, which the publisher was not given")]
    Bucket(#[from] Misplaced),
}

const NODE: &str = "the node";
const SERVICE: &str = "GitHub";

/// What the node says of a publisher.
#[derive(Debug, Deserialize)]
struct Standing {
    app: String,
    turn: u64,
    bucket: Option<String>,
}

/// The live version of an app, as a node says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Live {
    turn: u64,
    built: Option<Makings>,
    kept: Vec<String>,
}

impl Live {
    /// What it says it was built with and from, if it does.
    #[must_use]
    pub fn into_makings(self) -> Option<Makings> {
        self.built
    }

    /// What a job has to know to build it again, each by its name: the `turn`, which is how
    /// often the live version has changed, and the `go`, the `sdk` and the `commit` that it
    /// says it was built with and from.
    pub fn told(&self) -> impl Iterator<Item = (&'static str, String)> {
        let built = self.built.as_ref();
        let go = built.and_then(Makings::go).map(|go| go.to_string());
        let sdk = built.and_then(Makings::sdk).map(str::to_owned);
        let commit = built.and_then(Makings::commit).map(str::to_owned);
        let told = [("go", go), ("sdk", sdk), ("commit", commit)];
        let told = told
            .into_iter()
            .filter_map(|(name, said)| Some((name, said?)));
        std::iter::once(("turn", self.turn.to_string())).chain(told)
    }

    /// Whether the space keeps the version `edition`: it runs, is tried, or was once.
    #[must_use]
    pub fn keeps(&self, edition: Edition) -> bool {
        let edition = edition.to_string();
        self.kept.contains(&edition)
    }
}

/// What the node says of the files.
#[derive(Debug, Default, Deserialize)]
struct Noted {
    there: BTreeSet<String>,
    before: Vec<Families>,
}

#[derive(Debug, Deserialize)]
struct Lacking {
    lacking: Vec<String>,
}

/// How a job wants its version put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    right: Right,
    spread: Spread,
}

/// How a version that goes live comes to everybody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Spread {
    /// At once.
    #[default]
    AtOnce,
    /// By these steps: some people get it first.
    Gradually(Plan),
    /// At once, also when it cannot write this format, which the app wrote until
    /// now: none of before could run again.
    Leaving(Format),
}

impl From<Right> for Wanted {
    /// As `right` says, for everybody at once.
    fn from(right: Right) -> Self {
        Self {
            right,
            spread: Spread::AtOnce,
        }
    }
}

impl Wanted {
    /// Live, as `spread` says.
    #[must_use]
    pub const fn live(spread: Spread) -> Self {
        Self {
            right: Right::Live,
            spread,
        }
    }

    /// How a version that `wish` is for comes there: `None` when it is for none.
    fn debut(&self, wish: &Wish) -> Option<Debut> {
        let debut = wish.debut()?;
        Some(match self.spread {
            Spread::Leaving(format) => Debut::Leaving(format),
            Spread::AtOnce | Spread::Gradually(_) => debut,
        })
    }

    /// The steps by which it goes live, if it does by some.
    fn plan(&self) -> Option<Plan> {
        match &self.spread {
            Spread::Gradually(plan) => Some(plan.clone()),
            Spread::AtOnce | Spread::Leaving(_) => None,
        }
    }
}

/// A publisher's job, and the node that it asks.
#[derive(Debug)]
pub struct Courier<W> {
    line: W,
    /// Where the node takes what is of the publisher.
    at: String,
    id: PublisherId,
    /// The turn that a version is to follow: as the node says when it is put, if none is
    /// named.
    after: Option<u64>,
}

impl Courier<Arc<Fetcher>> {
    /// The job of the publisher `id` of `space`, that asks the node at `node`,
    /// such as `https://db.example`.
    ///
    /// # Errors
    ///
    /// Those of [`Fetcher::new`].
    pub fn new(node: &str, space: &SpaceName, id: PublisherId) -> io::Result<Self> {
        let fetcher = Fetcher::new("oleaph-publish")?.reading(MOST);
        Ok(Self::over(Arc::new(fetcher), node, space, id))
    }
}

impl<W: Line> Courier<W> {
    /// The same, that asks over `line`.
    pub fn over(line: W, node: &str, space: &SpaceName, id: PublisherId) -> Self {
        let node = node.trim_end_matches('/');
        Self {
            line,
            at: format!("{node}{PATH}{space}/{id}"),
            id,
            after: None,
        }
    }

    /// The same, whose versions go live only while the live one has changed as often as
    /// `turn` says, if it says: so a version that was built of the live one does not replace
    /// a newer one.
    #[must_use]
    pub fn after(self, turn: Option<u64>) -> Self {
        Self {
            after: turn,
            ..self
        }
    }

    /// All that the job asks for to put `built` as `wanted` says, where the
    /// publisher is of `app`: a token's audience is of this.
    ///
    /// # Errors
    ///
    /// When the node has no such publisher, or it is not for that, or `built`
    /// changed.
    pub async fn ask(&self, built: &Built, app: &AppName, wanted: Wanted) -> Result<Ask, Unsent> {
        Ok(self.parcel(built, app, &wanted).await?.0.ask(self.id))
    }

    /// The live version of the publisher's app.
    ///
    /// # Errors
    ///
    /// When the node has no such publisher, or does not answer.
    pub async fn live(&self) -> Result<Live, Unsent> {
        let at = format!("{}/live", self.at);
        let request = request(Method::GET, &at, None, Bytes::new())?;
        told(NODE, self.line.send(request).await)
    }

    /// All that the job asks for to remove what stands in for the publisher's
    /// app for the pull request `number`.
    #[must_use]
    pub fn ask_to_close(&self, number: u64) -> Ask {
        closing(number).ask(self.id)
    }

    /// Removes what stands in for the publisher's app for the pull request
    /// `number`, with its data, by the token that `pass` gives.
    ///
    /// # Errors
    ///
    /// When the node does not do it.
    pub async fn close(&self, number: u64, pass: Pass) -> Result<(), Unsent> {
        let delivery = self.delivery(closing(number), Vec::new(), pass);
        let _closed = delivery.asked(Method::POST, "", Bytes::new()).await?;
        Ok(())
    }

    /// Puts `built` as `wanted` says, where the publisher is of `app`, with the
    /// tokens that `pass` gives.
    ///
    /// # Errors
    ///
    /// Those of [`Courier::ask`], and when the node takes it not.
    pub async fn put(
        &self,
        built: &Built,
        (app, wanted): (&AppName, Wanted),
        pass: Pass,
    ) -> Result<Deployed, Unsent> {
        let (wish, list) = self.parcel(built, app, &wanted).await?;
        let right = wish.right;
        let debut = wanted.debut(&wish).ok_or(Unsent::Unread(NODE))?;
        let delivery = self.delivery(wish, list, pass);
        let to = match right {
            Right::PullRequest(number) => app
                .stand_in(number)
                .ok_or_else(|| Unsent::Long(app.clone()))?,
            Right::Live | Right::Candidate | Right::Closing(_) | _ => app.clone(),
        };
        deploy(built, &delivery, (&to, debut)).await
    }

    fn delivery(&self, wish: Wish, list: Vec<u8>, pass: Pass) -> Delivery<'_, W> {
        Delivery {
            courier: self,
            wish,
            list,
            token: Mutex::new(None),
            pass,
            there: Mutex::default(),
        }
    }

    /// What the job wishes for, and the list of its files as it is sent.
    async fn parcel(
        &self,
        built: &Built,
        app: &AppName,
        wanted: &Wanted,
    ) -> Result<(Wish, Vec<u8>), Unsent> {
        let request = request(Method::GET, &self.at, None, Bytes::new())?;
        let stands: Standing = told(NODE, self.line.send(request).await)?;
        if stands.app != app.as_str() {
            let of = stands.app.parse().map_err(|_| Unsent::Unread(NODE))?;
            return Err(Unsent::Other(of));
        }
        let given = stands.bucket.map(|name| name.parse()).transpose();
        built.suits(given.map_err(|_| Unsent::Unread(NODE))?.as_ref())?;
        let list = built.list()?;
        let body = built.digest()?;
        let body = body.bytes().try_into().map_err(|_| Unsent::Unread(NODE))?;
        let wish = Wish {
            right: wanted.right,
            turn: self.after.unwrap_or(stands.turn),
            contents: Contents::new(body, Sha256::digest(&list).into()),
            // The first version has none before it that the others could get.
            plan: wanted.plan().filter(|_| stands.turn > 0),
        };
        Ok((wish, list))
    }
}

/// What a job wishes for that removes a stand-in.
const fn closing(number: u64) -> Wish {
    Wish {
        right: Right::Closing(number),
        turn: 0,
        contents: Contents::NONE,
        plan: None,
    }
}

/// A request of `method` for `url` with `body`, by `authorization`.
fn request(
    method: Method,
    url: &str,
    authorization: Option<&str>,
    body: Bytes,
) -> Result<Request<Bytes>, Unsent> {
    let mut request = Request::builder().method(method).uri(url);
    if let Some(said) = authorization {
        request = request.header(AUTHORIZATION, said);
    }
    let unmade = |error| Unsent::Unreached(NODE, io::Error::other(error));
    request.body(body).map_err(unmade)
}

/// What `who` said in `answered`, unless it refused.
fn good(
    who: &'static str,
    answered: io::Result<Response<Vec<u8>>>,
) -> Result<(StatusCode, Vec<u8>), Unsent> {
    let (head, body) = answered
        .map_err(|error| Unsent::Unreached(who, error))?
        .into_parts();
    if head.status.is_success() {
        return Ok((head.status, body));
    }
    let why = String::from_utf8_lossy(&body).into_owned();
    Err(Unsent::Refused(who, head.status, why))
}

/// The JSON that `who` answered.
fn told<T: serde::de::DeserializeOwned>(
    who: &'static str,
    answered: io::Result<Response<Vec<u8>>>,
) -> Result<T, Unsent> {
    let (_, body) = good(who, answered)?;
    serde_json::from_slice(&body).map_err(|_| Unsent::Unread(who))
}

/// How many seconds after 1970 began `at` is.
fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// A version on its way to a node.
struct Delivery<'a, W> {
    courier: &'a Courier<W>,
    wish: Wish,
    /// The list of its files.
    list: Vec<u8>,
    pass: Pass,
    /// The token it brings while the node takes it.
    token: Mutex<Option<String>>,
    /// The keys the node has.
    there: Mutex<BTreeSet<String>>,
}

impl<W: Line> Delivery<'_, W> {
    /// A token, the last one if the node still took it.
    async fn token(&self) -> Result<String, Unsent> {
        let mut token = self.token.lock().await;
        if let Some(token) = &*token {
            return Ok(token.clone());
        }
        let new = match &self.pass {
            Pass::Token(made) => made.clone(),
            Pass::Errand(errand) => self.fetched(errand).await?,
            Pass::Machine(machine) => {
                let mut id = [0; 16];
                let drawn = getrandom::fill(&mut id);
                drawn.map_err(|error| Unsent::Unsigned(io::Error::other(error)))?;
                machine.token(&self.ask(), id, seconds(SystemTime::now()))
            }
        };
        *token = Some(new.clone());
        drop(token);
        Ok(new)
    }

    /// All that the job asks for.
    fn ask(&self) -> Ask {
        self.wish.ask(self.courier.id)
    }

    /// The token that GitHub gives for `errand`.
    async fn fetched(&self, errand: &Errand) -> Result<String, Unsent> {
        let url = errand.url(&self.ask());
        let asked = request(
            Method::GET,
            &url,
            Some(&errand.authorization()),
            Bytes::new(),
        )?;
        let (_, answer) = good(SERVICE, self.courier.line.send(asked).await)?;
        Errand::token(&answer).ok_or(Unsent::Unread(SERVICE))
    }

    /// Takes `old` for a token that holds no more: whether there may be
    /// another.
    async fn drop_token(&self, old: &str) -> bool {
        let mut token = self.token.lock().await;
        if token.as_deref() == Some(old) {
            *token = None;
        }
        drop(token);
        matches!(self.pass, Pass::Errand(_) | Pass::Machine(_))
    }

    /// What the node answers `method` at `path` below the publisher's, with
    /// `body`.
    async fn asked(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
    ) -> Result<(StatusCode, Vec<u8>), Unsent> {
        let url = format!("{}{path}?{}", self.courier.at, self.wish.query());
        let token = self.token().await?;
        let answered = self.shown(&token, (&method, &url), body.clone()).await;
        // It takes long to send many files, and a token is short-lived.
        match answered {
            Err(Unsent::Refused(_, StatusCode::UNAUTHORIZED, _))
                if self.drop_token(&token).await =>
            {
                let another = self.token().await?;
                self.shown(&another, (&method, &url), body).await
            }
            answered => answered,
        }
    }

    /// What the node answers a request that brings `token`.
    async fn shown(
        &self,
        token: &str,
        (method, url): (&Method, &str),
        body: Bytes,
    ) -> Result<(StatusCode, Vec<u8>), Unsent> {
        let bearer = format!("Bearer {token}");
        let mut request = request(method.clone(), url, Some(&bearer), body)?;
        if let Pass::Machine(machine) = &self.pass {
            let key = machine.key().parse();
            let key = key.map_err(|error| Unsent::Unsigned(io::Error::other(error)))?;
            let _before = request.headers_mut().insert(KEY, key);
        }
        good(NODE, self.courier.line.send(request).await)
    }
}

impl<W: Line> Destination for Delivery<'_, W> {
    type Error = Unsent;

    async fn before(&self, _: &AppName) -> Result<Vec<Families>, Unsent> {
        let list = Bytes::from(self.list.clone());
        let (_, answer) = self.asked(Method::POST, "/files", list).await?;
        let noted: Noted = serde_json::from_slice(&answer).map_err(|_| Unsent::Unread(NODE))?;
        *self.there.lock().await = noted.there;
        Ok(noted.before)
    }

    /// The node did as it told which there were before.
    async fn record(
        &self,
        _: &AppName,
        _: Edition,
        _: &oleaph_deploy::Contents,
    ) -> Result<(), Unsent> {
        Ok(())
    }

    async fn lacking(&self, mut keys: BTreeSet<ObjectKey>) -> Result<BTreeSet<ObjectKey>, Unsent> {
        let there = self.there.lock().await;
        keys.retain(|key| !there.contains(key.as_str()));
        drop(there);
        Ok(keys)
    }

    async fn file(&self, name: &FileName) -> Result<Option<Vec<u8>>, Unsent> {
        let path = format!("/files/{name}");
        match self.asked(Method::GET, &path, Bytes::new()).await {
            Ok((_, body)) => Ok(Some(body)),
            Err(Unsent::Refused(_, StatusCode::NOT_FOUND, _)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn keep(&self, key: &ObjectKey, body: Vec<u8>) -> Result<(), Unsent> {
        let path = format!("/files/{}", key.as_str());
        let _kept = self.asked(Method::PUT, &path, body.into()).await?;
        Ok(())
    }

    async fn place(&self, version: Version<'_>) -> Result<Editions, Unsent> {
        let send = |sent: Consignment| async move {
            let bytes = sent.to_bytes();
            let bytes = bytes.map_err(|error| Unsent::Unreached(NODE, error))?;
            let (status, answer) = self.asked(Method::POST, "", bytes.into()).await?;
            if status != StatusCode::ACCEPTED {
                return Ok::<_, Unsent>(ControlFlow::Break(()));
            }
            let answer: Lacking =
                serde_json::from_slice(&answer).map_err(|_| Unsent::Unread(NODE))?;
            let parts = answer.lacking.iter().map(|hex| {
                let hash = oleaph_crypto::from_hex(hex)?.try_into().ok()?;
                Some(Lacked::new(Digest::of_component(hash), None))
            });
            let parts: Option<Vec<Lacked>> = parts.collect();
            Ok(ControlFlow::Continue(parts.ok_or(Unsent::Unread(NODE))?))
        };
        let version_of = (version.app, version.body.as_slice(), version.debut);
        // The node tells no one what it keeps, so each part goes by itself.
        let fetch = |_| std::future::ready(Ok(None));
        let placed = Consignment::send(version_of, send, fetch).await?;
        placed.ok_or(Unsent::Unread(NODE))?;
        Ok(Editions::new(Digest::component(&version.body)))
    }

    /// The node sees to it.
    async fn tidy(&self, _: &AppName, _: &Editions) -> Result<usize, Unsent> {
        Ok(0)
    }
}
