//! What answers the questions that clients follow.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::thread::available_parallelism;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use http_body_util::BodyExt as _;
use hyper::StatusCode;
use hyper::body::Bytes;
use hyper::header::{CACHE_CONTROL, RETRY_AFTER, SET_COOKIE, VARY};
use oleaph_client::{Direct, Results, Shards};
use oleaph_doors::{Full, Load};
use oleaph_live::{Found, Keeper, Listening, News, Once, Rest, Session, Source, Unfound, Worked};
use oleaph_query::{Known, Queries};
use oleaph_shard::SpaceId;
use oleaph_storage::{Call, Face, Reads};
use serde::Serialize;

use super::asks::{Ask, What};
use crate::MOST_MESSAGE;
use crate::answer::{Answer, Called};
use crate::asked::numbered::numbered;
use crate::asked::rates::Tab;
use crate::pages::watched::{Later, Remains, Watcher};

/// How long an answer is good for that may rest on more than what the shards
/// hold: on what time it is, for one.
const AGES: Duration = Duration::from_secs(60);

/// How long one is that says to ask again later.
const LATER: Duration = Duration::from_secs(5);

/// A client's name for a question.
pub(super) type Name = String;

/// What of some shards is kept up to date, for those who follow it: the
/// connections of all servers that are given the same share the answers.
#[derive(Clone)]
pub struct Live(Arc<dyn Keeps>);

#[cfg(test)]
impl Live {
    /// What `keeps` keeps up to date.
    pub(super) fn kept_by(keeps: impl Keeps + 'static) -> Self {
        Self(Arc::new(keeps))
    }
}

impl Live {
    /// What `shards` hold. What is counted of the queries, each of those
    /// that `known` makes counts, and as many nodes answer a call as `reads`
    /// says.
    ///
    /// # Errors
    ///
    /// When the system has nothing random to tell who listens by.
    pub fn of<S>(
        shards: S,
        known: impl Fn() -> Known + Send + Sync + 'static,
        reads: impl Fn(SpaceId, &Call) -> Reads + Send + Sync + 'static,
    ) -> io::Result<Self>
    where
        S: Shards + Send + 'static,
    {
        let reads: Believing = Arc::new(reads);
        let reader = Reader {
            known: Box::new(known),
            reads: Arc::clone(&reads),
        };
        let cores = available_parallelism().unwrap_or(NonZeroUsize::MIN);
        let keeper = Arc::new(Keeper::new(shards, reader, cores)?);
        Ok(Self(Arc::new(Keeping { keeper, reads })))
    }

    /// Hears what changes, for as long as it is polled: without it those who
    /// follow hear of a change only as they follow more.
    pub async fn listen(&self) {
        self.0.listen().await;
    }

    /// What runs calls whose answers are kept while what they read is so.
    pub(crate) fn watcher(&self) -> Arc<dyn Watcher> {
        Arc::<dyn Keeps>::clone(&self.0)
    }

    /// What keeps the results of apps that are worked out from several of the
    /// shards: none yet.
    #[must_use]
    pub fn results(&self) -> Arc<dyn Results> {
        self.0.results()
    }

    /// The questions of one more client: none yet.
    pub(super) fn session(&self) -> Box<dyn Follows> {
        self.0.session()
    }
}

impl fmt::Debug for Live {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Live").finish_non_exhaustive()
    }
}

/// A [`Keeper`], whatever its shards are.
pub(super) trait Keeps: Watcher {
    fn listen(&self) -> Later<'_, ()>;
    fn session(&self) -> Box<dyn Follows>;
    fn results(&self) -> Arc<dyn Results>;
}

struct Keeping<S: Shards + Send> {
    keeper: Arc<Keeper<S, Reader>>,
    reads: Believing,
}

impl<S: Shards + Send + 'static> Keeps for Keeping<S> {
    fn listen(&self) -> Later<'_, ()> {
        Box::pin(self.keeper.listen())
    }

    fn session(&self) -> Box<dyn Follows> {
        Box::new(Session::<S, Reader, Name>::new(Arc::clone(&self.keeper)))
    }

    fn results(&self) -> Arc<dyn Results> {
        Arc::new(Worked::new(Arc::clone(&self.keeper)))
    }
}

impl<S: Shards + Send + 'static> Watcher for Keeping<S> {
    fn run<'of>(
        &'of self,
        (space, call): (SpaceId, Call),
        tab: &'of Tab,
    ) -> Later<'of, (Called, Option<Arc<dyn Remains>>)> {
        Box::pin(async move {
            let reads = self.reads.as_ref();
            let running = Running {
                space,
                call,
                tab,
                reads,
            };
            let (called, rest) = self.keeper.once(&running).await;
            let remains = rest.map(|rest| -> Arc<dyn Remains> {
                let keeper = Arc::clone(&self.keeper);
                Arc::new(Resting { keeper, rest })
            });
            (called, remains)
        })
    }
}

/// What a call read, on the shards of a keeper.
struct Resting<S: Shards + Send> {
    keeper: Arc<Keeper<S, Reader>>,
    rest: Rest,
}

impl<S: Shards + Send> fmt::Debug for Resting<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Resting").field(&self.rest).finish()
    }
}

impl<S: Shards + Send + 'static> Remains for Resting<S> {
    fn remains(&self) -> Later<'_, bool> {
        Box::pin(self.keeper.remains(&self.rest))
    }
}

/// A [`Session`], whatever its shards are.
pub(super) trait Follows: Send {
    /// See [`Session::follow`].
    fn follow(&mut self, name: Name, ask: Ask);
    /// See [`Session::exchange`].
    fn exchange(&mut self, name: &Name, ask: Ask);
    /// See [`Session::leave`].
    fn leave(&mut self, name: &Name);
    /// See [`Session::answer`].
    fn answer(&self, name: &Name) -> Option<&Told>;
    /// See [`Session::next`].
    fn next(&mut self) -> Later<'_, News<Name>>;
}

impl<S: Shards + Send + 'static> Follows for Session<S, Reader, Name> {
    fn follow(&mut self, name: Name, ask: Ask) {
        Self::follow(self, name, ask);
    }

    fn exchange(&mut self, name: &Name, ask: Ask) {
        Self::exchange(self, name, ask);
    }

    fn leave(&mut self, name: &Name) {
        Self::leave(self, name);
    }

    fn answer(&self, name: &Name) -> Option<&Told> {
        Self::answer(self, name)
    }

    fn next(&mut self) -> Later<'_, News<Name>> {
        Box::pin(Self::next(self))
    }
}

/// How many nodes answer a call to a space.
type Believing = Arc<dyn Fn(SpaceId, &Call) -> Reads + Send + Sync>;

/// Answers questions as a server does the requests that they are.
struct Reader {
    known: Box<dyn Fn() -> Known + Send + Sync>,
    /// How many nodes answer a call.
    reads: Believing,
}

/// A call of an app of a space, and who pays for it.
struct Running<'of> {
    space: SpaceId,
    call: Call,
    tab: &'of Tab,
    reads: &'of (dyn Fn(SpaceId, &Call) -> Reads + Send + Sync),
}

impl<S: Shards + Send> Once<S> for Running<'_> {
    type Found = Called;

    async fn read(&self, shards: &Listening<'_, S>) -> Called {
        let call = numbered(self.call.clone(), SystemTime::now());
        // Those who follow take turns with those who ask.
        let call = call.sent_from(self.tab.sender());
        let request = call.request();
        let reads = (self.reads)(self.space, &call);
        let ran = Direct::new(shards)
            .run_metered(self.space, &call, reads)
            .await;
        (request, ran.map(|ran| self.tab.put(ran)))
    }
}

impl<S: Shards + Send> Source<S> for Reader {
    type Ask = Ask;
    type Answer = Told;

    async fn answer(&self, ask: &Ask, shards: &Listening<'_, S>) -> Result<Found<Told>, Unfound> {
        // Whoever has no fuel left hears nothing more until they do.
        ask.tab().left().map_err(|_spent| Unfound::new())?;
        let (answer, ages) = match ask.what() {
            What::Call(space, call, face) => {
                let running = Running {
                    space: *space,
                    call: call.clone(),
                    tab: ask.tab(),
                    reads: self.reads.as_ref(),
                };
                let (_, ran) = running.read(shards).await;
                // Its number is another each time, which is no other answer.
                let called = (None, ran);
                let answer = match face {
                    Face::Handler => Answer::visited(called),
                    Face::Procedures | _ => Answer::of(called),
                };
                (answer, Some(AGES))
            }
            What::Query(space, caller, query) => {
                let queries = Queries::knowing(shards, Arc::new((self.known)()));
                let queries = queries.by(*caller);
                let text = query.text().clone();
                let answered = queries.read(*space, text, query.parameters()).await;
                let ages = answered.is_err().then_some(AGES);
                (Answer::queried(answered), ages)
            }
        };
        let (told, fate) = Told::of(answer).await?;
        let (told, fate) = match told.held(Load::from(ask.whom().network())) {
            Ok(told) => (told, fate),
            // Whoever holds less by then hears of it.
            Err(_full) => {
                let why = Told::why(StatusCode::SERVICE_UNAVAILABLE, CROWDED);
                (why.await, Fate::Later)
            }
        };
        let found = Found::new(told);
        Ok(match (ages, fate) {
            (_, Fate::Later) => found.within(LATER),
            (Some(ages), Fate::Stands) => found.within(ages),
            (None, Fate::Stands) => found,
        })
    }
}

/// Why nothing more is held for a client.
pub(super) const CROWDED: &str = "too much is followed at once: follow less, or try again";

/// How long an answer stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fate {
    Stands,
    /// It says to ask again.
    Later,
}

/// What the node holds of an answer, which says nothing of the answer.
#[derive(Debug)]
struct Held {
    _load: Option<Load>,
}

impl PartialEq for Held {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Held {}

/// An answer, as a client is told it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Told {
    status: StatusCode,
    headers: BTreeMap<String, String>,
    body: Bytes,
    whose: Whose,
    load: Held,
}

/// Whom an answer may be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Whose {
    /// Everybody who asks for the same.
    Anyones,
    /// Only whoever it was made for.
    Theirs,
}

impl Told {
    /// `answer`, and how long it stands.
    ///
    /// # Errors
    ///
    /// When it says that the shards did not answer for now.
    pub(super) async fn of(answer: Answer) -> Result<(Self, Fate), Unfound> {
        if answer.points() {
            let why = "an answer that points to an object is not followed";
            return Ok((
                Self::why(StatusCode::NOT_IMPLEMENTED, why).await,
                Fate::Stands,
            ));
        }
        let (told, fate) = Self::read(answer).await;
        let is_passing = [
            StatusCode::CONFLICT,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
        ]
        .contains(&told.status);
        if is_passing && fate == Fate::Stands {
            return Err(Unfound::new());
        }
        if told.body.len() > MOST_MESSAGE {
            let why = "an answer that is followed has 1 MiB at most: ask for less at once";
            return Ok((
                Self::why(StatusCode::PAYLOAD_TOO_LARGE, why).await,
                Fate::Stands,
            ));
        }
        Ok((told, fate))
    }

    /// The answer of `status` that says `why` there is no other.
    async fn why(status: StatusCode, why: &str) -> Self {
        Self::read(Answer::why(status, why.to_owned())).await.0
    }

    async fn read(answer: Answer) -> (Self, Fate) {
        let (parts, body) = answer.into_response().into_parts();
        let body = match body.collect().await {
            Ok(body) => body.to_bytes(),
            Err(never) => match never {},
        };
        let fate = if parts.headers.contains_key(RETRY_AFTER) {
            Fate::Later
        } else {
            Fate::Stands
        };
        let whose = whose(&parts.headers);
        let mut headers = BTreeMap::<String, String>::new();
        for (name, value) in &parts.headers {
            // A page's scripts are not to see a cookie.
            if name == SET_COOKIE || name == RETRY_AFTER {
                continue;
            }
            let value = String::from_utf8_lossy(value.as_bytes());
            let _several = headers
                .entry(name.as_str().to_owned())
                .and_modify(|all| {
                    all.push_str(", ");
                    all.push_str(&value);
                })
                .or_insert_with(|| value.clone().into_owned());
        }
        let status = parts.status;
        let told = Self {
            status,
            headers,
            body,
            whose,
            load: Held { _load: None },
        };
        (told, fate)
    }

    /// The answer, whose bytes `load` counts for as long as it is held.
    fn held(mut self, mut load: Load) -> Result<Self, Full> {
        let headers = self.headers.iter();
        let headers = headers.map(|(name, value)| name.len().saturating_add(value.len()));
        load.hold(headers.fold(self.body.len(), usize::saturating_add))?;
        self.load = Held { _load: Some(load) };
        Ok(self)
    }

    pub(super) const fn whose(&self) -> Whose {
        self.whose
    }

    /// What the client is told of the answer to `name`.
    pub(super) fn line(&self, name: &str) -> String {
        let body = std::str::from_utf8(&self.body).ok();
        let encoded = || base64::engine::general_purpose::STANDARD.encode(&self.body);
        let base64 = body.is_none().then(encoded);
        let line = Line {
            name,
            status: self.status.as_u16(),
            headers: &self.headers,
            body,
            base64,
        };
        // Strings and numbers are always JSON.
        serde_json::to_string(&line).unwrap_or_default()
    }
}

/// Whom the answer with `headers` may be told, as they say (RFC 9111).
fn whose(headers: &hyper::HeaderMap) -> Whose {
    let listed = |name| {
        let values = headers.get_all(name).iter();
        let values = values.flat_map(|value| value.to_str().unwrap_or("*").split(','));
        values.map(|value| value.trim().to_ascii_lowercase())
    };
    let says = |word: &str| listed(CACHE_CONTROL).any(|said| said == word);
    let is_anyones = says("public")
        && !["private", "no-store"].into_iter().any(says)
        && !headers.contains_key(SET_COOKIE)
        && listed(VARY).all(|field| field.is_empty() || field == "accept-encoding");
    if is_anyones {
        Whose::Anyones
    } else {
        Whose::Theirs
    }
}

#[derive(Serialize)]
struct Line<'told> {
    name: &'told str,
    status: u16,
    headers: &'told BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'told str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base64: Option<String>,
}

#[cfg(test)]
mod tests {
    use hyper::HeaderMap;
    use hyper::header::{HeaderName, HeaderValue};

    use super::{Whose, whose};

    #[test]
    fn only_what_an_app_calls_public_is_anyones() {
        let of = |headers: &[(&'static str, &'static str)]| {
            let headers = headers.iter().map(|(name, value)| {
                (
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            });
            whose(&headers.collect::<HeaderMap>())
        };
        let public = ("cache-control", "max-age=5, Public");
        assert_eq!(of(&[public]), Whose::Anyones);
        assert_eq!(of(&[public, ("vary", "Accept-Encoding")]), Whose::Anyones);
        for theirs in [
            vec![],
            vec![("cache-control", "max-age=5")],
            vec![("cache-control", "public, private")],
            vec![("cache-control", "public, no-store")],
            vec![public, ("vary", "cookie")],
            vec![public, ("vary", "accept-encoding, cookie")],
            vec![public, ("set-cookie", "a=1")],
        ] {
            assert_eq!(of(&theirs), Whose::Theirs, "{theirs:?}");
        }
    }
}
