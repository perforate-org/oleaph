//! Whom a visit of an app is of, while some people get another version of the
//! app before everybody does (`specs/rollout`).
//!
//! Those who do are told by a name of their own: the one a request says by
//! [`PERSON`], a cookie or a header, or else the principal who signed it. A
//! browser that has none is given one, while there is such a version. The
//! shard decides who gets which as it applies the call; the server works it
//! out too, for how the app meets the web and which pages to look among.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::HeaderMap;
use hyper::header::{CACHE_CONTROL, COOKIE, HeaderValue, SET_COOKIE};
use oleaph_crypto::Principal;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Edition, Person};
use oleaph_web::cookies;

use crate::Apps;
use crate::signed::Witness;

/// The cookie, and the header, that tell whoever makes a request from others.
///
/// The header is for a client that keeps no cookies, and goes first. Both may
/// hold anything, and prove nothing: they only choose among the versions of an
/// app that people get.
pub const PERSON: &str = "oleaph-person";

/// How long a browser keeps its name, in seconds: 30 days, for a version that
/// is held for a while.
const KEPT: u32 = 30 * 24 * 60 * 60;

/// Whom a visit is of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Visitor {
    person: Option<Person>,
    given: Option<Edition>,
}

impl Visitor {
    /// Whoever sent `headers` to `app` of `space`, signed by `signer` if
    /// anyone, and the name they are given if they had none.
    pub(crate) fn of(
        apps: &impl Apps,
        (space, app): (SpaceId, &AppName),
        headers: &HeaderMap,
        signer: Option<&Principal>,
    ) -> (Self, Option<Greeting>) {
        if apps.witness(space) != Witness::Node {
            return (Self::default(), None);
        }
        let told = person(apps, space, headers);
        let Some(candidate) = apps.candidate(space, app) else {
            // The shards may know of one already.
            let visitor = Self {
                person: told,
                given: None,
            };
            return (visitor, None);
        };
        let known = told.or_else(|| signer.map(|by| Person::named(by.as_bytes())));
        let greeted = known.is_none().then(Greeting::new).flatten();
        let (person, greeting) = greeted.unzip();
        let person = known.or(person);
        let given = person
            .filter(|person| candidate.cohort().holds(*person))
            .map(|_| Edition::of(candidate.digest()));
        (Self { person, given }, greeting)
    }

    /// Whom its calls say they are of.
    pub(crate) const fn person(&self) -> Option<Person> {
        self.person
    }

    /// The version they get in place of the one that the app runs for others,
    /// as far as the server knows.
    pub(crate) const fn given(&self) -> Option<Edition> {
        self.given
    }
}

/// Whom `headers` say a request to `space` is of, if they say and calls may
/// tell its shards: where the caller alone is believed, a call says no more
/// than what they signed.
pub(crate) fn person(apps: &impl Apps, space: SpaceId, headers: &HeaderMap) -> Option<Person> {
    if apps.witness(space) != Witness::Node {
        return None;
    }
    let sent = headers.get_all(COOKIE).iter().map(HeaderValue::as_bytes);
    let mut named = cookies(sent, PERSON);
    let header = headers.get(PERSON).map(HeaderValue::as_bytes);
    header
        .or_else(|| named.next().map(str::as_bytes))
        .filter(|name| !name.is_empty())
        .map(Person::named)
}

/// The name that a browser without one is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Greeting(String);

impl Greeting {
    /// A new name, and whom it tells. `None` when the system has nothing
    /// random: the visit is then of nobody in particular.
    pub(crate) fn new() -> Option<(Person, Self)> {
        let mut name = [0; 16];
        getrandom::fill(&mut name).ok()?;
        let name = URL_SAFE_NO_PAD.encode(name);
        Some((Person::named(name.as_bytes()), Self(name)))
    }

    /// Has the answer with `headers` give the name, unless others may be given
    /// the same answer by a cache on its way.
    pub(crate) fn give(&self, headers: &mut HeaderMap) {
        let says = headers.get_all(CACHE_CONTROL).iter();
        let says: Vec<String> = says
            .map(|says| String::from_utf8_lossy(says.as_bytes()).to_ascii_lowercase())
            .collect();
        let say = |word: &str| says.iter().any(|says| says.contains(word));
        if !say("private") && ["public", "max-age", "s-maxage"].into_iter().any(say) {
            return;
        }
        let cookie = format!(
            "{PERSON}={}; Path=/; Max-Age={KEPT}; HttpOnly; SameSite=Lax",
            self.0
        );
        if let Ok(cookie) = HeaderValue::from_str(&cookie) {
            let _appended = headers.append(SET_COOKIE, cookie);
        }
    }
}
