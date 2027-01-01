//! Apps served at domains of their owners' own.
//!
//! An app's owner says so twice, as a custom domain of the Internet
//! Computer is claimed, and no one keeps a table of it:
//!
//! - the domain names the app, `<app>.<space>`, in the one `TXT` record
//!   of `_oleaph.<domain>` ([`Apps::texts`]), so that no one but who runs
//!   the domain has it served;
//! - the app names the domain, on a line of what its handler answers to a
//!   `GET` of [`LISTED`], so that no domain shows an app as its own, nor
//!   has a certificate made, unless the app agrees.
//!
//! A request to such a domain is one to the app at the origin [`Hosting`]
//! gives it: its `Host` becomes that origin's, and `x-forwarded-host`, which
//! no other request keeps, says which domain it came to, as behind any
//! reverse proxy. So whatever is
//! kept, signed and checked by an app's host is the same at every domain of
//! its own, and no shard has to know them.
//!
//! What a look found is told at once from then on, as another look goes on
//! behind it once it is old. A look that fails, as when a name server is
//! down, leaves what was found before.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use hyper::Uri;
use hyper::header::{HOST, HeaderMap, HeaderName, HeaderValue};
use hyper::http::request::Parts;
use hyper::{Method, StatusCode};
use oleaph_edge::{host, target_of};
use oleaph_storage::{AppName, SignInApp, is_label};
use parking_lot::Mutex;
use tokio::sync::{OwnedMutexGuard, Semaphore};
use tokio::time::Instant;

use super::{Hosting, Visit};
use crate::answer::Answer;
use crate::asked::numbered::called;
use crate::asked::rates::Tab;
use crate::{Apps, Face, Untold};

/// The path at which an app's handler lists the domains it is served at,
/// one a line.
pub const LISTED: &str = "/.well-known/oleaph-domains";

/// The path at which each app's origin and domain tells the host that
/// requests to it are signed for: that of its origin.
const SIGNED_FOR: &str = "/.well-known/oleaph-host";

/// The path at which each app's origin and domain tells which app it is, as the
/// setting of a space that takes its sign-ins names it, or with
/// `?host=<host>`, which one is served there: so the page of an app that signs
/// people in learns from its own server, and not from who asks it to, for which
/// space that is.
const PLACED: &str = "/.well-known/oleaph-place";

/// The path that tells a proxy in front of the server, which asks with
/// `?domain=<domain>`, whether an app is served there: Caddy's `ask`.
const SERVED: &str = "/_domains";

/// The label under a domain whose `TXT` record names the domain's app.
const RECORD: &str = "_oleaph";

/// The header that says which host a request came to before a proxy, or the
/// server, put another in its place.
pub(crate) const FORWARDED: HeaderName = HeaderName::from_static("x-forwarded-host");

/// How long the app a domain was found to be of is told before another look.
const FOUND_FOR: Duration = Duration::from_secs(5 * 60);
/// How long nothing, or a look that failed, is.
const MISSED_FOR: Duration = Duration::from_secs(30);
/// How many domains are remembered: whoever connects may name any.
const MOST_KNOWN: usize = 4096;
/// How many domains are looked at for the first time at once.
const MOST_LOOKS: usize = 64;
/// The longest a domain name is.
const LONGEST: usize = 253;

/// The domain a request came to, when it is one of its app's own: the server
/// found it so, whatever the request says it came through.
#[derive(Debug, Clone)]
pub(crate) struct Domain(HeaderValue);

impl Domain {
    /// Its name, with the port the request names.
    pub(crate) const fn named(&self) -> &HeaderValue {
        &self.0
    }
}

/// An app, by its space's name and its own.
type Site = (String, AppName);

/// The domains one server knows the apps of.
#[derive(Debug)]
pub(crate) struct Domains {
    known: Mutex<HashMap<String, Arc<Known>>>,
    looks: Semaphore,
}

impl Default for Domains {
    fn default() -> Self {
        Self {
            known: Mutex::default(),
            looks: Semaphore::new(MOST_LOOKS),
        }
    }
}

/// What is known of one domain.
#[derive(Debug, Default)]
struct Known {
    told: Mutex<Option<Told>>,
    /// Held by whoever looks, so that one does at a time.
    looking: Arc<tokio::sync::Mutex<()>>,
}

/// What the last look at a domain found.
#[derive(Debug, Clone)]
struct Told {
    site: Option<Site>,
    /// When it is time for another.
    until: Instant,
}

impl Told {
    /// `site`, found just now, to be told for `lasting`.
    fn lasting(site: Option<Site>, lasting: Duration) -> Self {
        let now = Instant::now();
        let until = now.checked_add(lasting).unwrap_or(now);
        Self { site, until }
    }
}

impl Known {
    /// What the last look found, if there was one.
    fn told(&self) -> Option<Told> {
        self.told.lock().clone()
    }

    /// Looks at the domain `name`, as whoever `_looking` lets, unless
    /// another look that it waited for just did.
    async fn look<A: Apps>(
        &self,
        _looking: OwnedMutexGuard<()>,
        apps: &A,
        name: &str,
    ) -> Option<Site> {
        let before = self.told();
        if let Some(told) = &before
            && told.until > Instant::now()
        {
            return told.site.clone();
        }
        let looked = site_of(apps, name).await;
        let lasting = match looked {
            Ok(Some(_)) => FOUND_FOR,
            Ok(None) | Err(Untold) => MISSED_FOR,
        };
        let site = looked.unwrap_or_else(|Untold| before.and_then(|told| told.site));
        *self.told.lock() = Some(Told::lasting(site.clone(), lasting));
        site
    }
}

impl Domains {
    /// The app that `domain` is served by, once a first look at it ended.
    pub(crate) async fn site<A: Apps>(&self, apps: &Arc<A>, domain: &str) -> Option<Site> {
        let known = self.known(domain)?;
        let Some(told) = known.told() else {
            let _look = self.looks.acquire().await.ok()?;
            let looking = Arc::clone(&known.looking);
            return known
                .look(looking.lock_owned().await, apps.as_ref(), domain)
                .await;
        };
        if told.until <= Instant::now()
            && let Ok(looking) = Arc::clone(&known.looking).try_lock_owned()
        {
            let (apps, domain) = (Arc::clone(apps), domain.to_owned());
            drop(tokio::spawn(async move {
                known.look(looking, apps.as_ref(), &domain).await
            }));
        }
        told.site
    }

    /// The domain `name`, remembered from now on: `None` when too many
    /// that are served are.
    fn known(&self, name: &str) -> Option<Arc<Known>> {
        let mut known = self.known.lock();
        if let Some(domain) = known.get(name) {
            return Some(Arc::clone(domain));
        }
        if known.len() >= MOST_KNOWN {
            known.retain(|_, domain| domain.told().is_none_or(|told| told.site.is_some()));
        }
        (known.len() < MOST_KNOWN).then(|| Arc::clone(known.entry(name.to_owned()).or_default()))
    }

    /// Makes the request of `parts` one to its app's origin, if it is to a
    /// domain of the app's own. The answer to it, if it asks the server
    /// itself about its domains.
    pub(crate) async fn come<A: Apps>(&self, apps: &Arc<A>, parts: &mut Parts) -> Option<Answer> {
        let hosting = apps.hosting()?;
        // Only a domain found to be an app's own is told of.
        let _claimed = parts.headers.remove(FORWARDED);
        self.settle(apps, hosting, parts).await;
        let Some((space, shown)) = hosting.hosted(&parts.uri, &parts.headers) else {
            return self.served(apps, hosting, parts).await;
        };
        if parts.method != Method::GET {
            return None;
        }
        match parts.uri.path() {
            SIGNED_FOR => Some(Answer::why(StatusCode::OK, hosting.host(&space, &shown))),
            PLACED => {
                let site = match queried(&parts.uri, "host") {
                    None => Some((space, shown.app().clone())),
                    Some(host) => self.served_at(apps, hosting, &host).await,
                };
                Some(placed(&**apps, site).await)
            }
            _ => None,
        }
    }

    /// The app served at `host`, in lowercase: at its origin or a domain of its
    /// own.
    async fn served_at<A: Apps>(
        &self,
        apps: &Arc<A>,
        hosting: &Hosting,
        host: &str,
    ) -> Option<Site> {
        if let Some((space, shown)) = hosting.at(host) {
            return Some((space, shown.app().clone()));
        }
        self.site(apps, domain(host, hosting)?).await
    }

    /// Makes the request of `parts`, if it is to a domain of an app's own,
    /// one to the origin `hosting` gives the app.
    async fn settle<A: Apps>(&self, apps: &Arc<A>, hosting: &Hosting, parts: &mut Parts) {
        let Some(named) = host(&parts.uri, &parts.headers).map(str::to_ascii_lowercase) else {
            return;
        };
        let Some(domain) = domain(&named, hosting) else {
            return;
        };
        let Some((space, app)) = self.site(apps, domain).await else {
            return;
        };
        let (Ok(host), Ok(named), Ok(target)) = (
            HeaderValue::from_str(&hosting.host(&space, &app.into())),
            HeaderValue::from_str(&named),
            target_of(&parts.uri).parse::<Uri>(),
        ) else {
            return;
        };
        parts.uri = target;
        let _asked = parts.headers.insert(HOST, host);
        let _none = parts.headers.insert(FORWARDED, named.clone());
        let _first = parts.extensions.insert(Domain(named));
    }

    /// Whether an app is served at the domain a request of `parts` asks of,
    /// if it asks that of the server itself.
    async fn served<A: Apps>(
        &self,
        apps: &Arc<A>,
        hosting: &Hosting,
        parts: &Parts,
    ) -> Option<Answer> {
        if parts.method != Method::GET || parts.uri.path() != SERVED {
            return None;
        }
        let asked = queried(&parts.uri, "domain");
        let site = match asked.as_deref().and_then(|asked| domain(asked, hosting)) {
            Some(domain) => self.site(apps, domain).await,
            None => None,
        };
        Some(match site {
            Some((space, app)) => Answer::why(StatusCode::OK, format!("{}.{space}", app.as_str())),
            None => unserved(),
        })
    }
}

/// What the query of `uri` says `name` is, in lowercase.
fn queried(uri: &Uri, name: &str) -> Option<String> {
    let mut fields = uri
        .query()?
        .split('&')
        .filter_map(|field| field.split_once('='));
    fields.find_map(|(field, value)| (field == name).then(|| value.to_ascii_lowercase()))
}

/// The answer to who asks of a host at which no app is served.
fn unserved() -> Answer {
    let why = "no app is served at that domain".to_owned();
    Answer::why(StatusCode::NOT_FOUND, why)
}

/// Where the app of `site` is.
async fn placed(apps: &impl Apps, site: Option<Site>) -> Answer {
    let Some((name, app)) = site else {
        return unserved();
    };
    let place = match apps.space(&name).await {
        Some(space) => apps.place(space),
        None => None,
    };
    place.map_or_else(unserved, |place| {
        Answer::why(StatusCode::OK, SignInApp::new(place, app).to_string())
    })
}

/// The domain the host `named`, in lowercase, names, if it may be one of an
/// app's own: a name of two labels or more that is no address, nor at or
/// below the origins of `hosting`.
pub(crate) fn domain<'named>(named: &'named str, hosting: &Hosting) -> Option<&'named str> {
    let name = named.split(':').next()?;
    let mut labels = name.rsplit('.');
    let top = labels.next()?;
    let lettered = top.bytes().any(|byte| byte.is_ascii_alphabetic());
    let apart = |label: &str| !label.starts_with('-') && !label.ends_with('-');
    let spelled = |label: &str| {
        (1..=63).contains(&label.len())
            && apart(label)
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let longest = LONGEST.saturating_sub(RECORD.len().saturating_add(1));
    let is_domain = lettered
        && labels.next().is_some()
        && name.len() <= longest
        && name.split('.').all(spelled)
        && !hosting.covers(name);
    is_domain.then_some(name)
}

/// The app `domain` is of, by its record and what the app lists.
async fn site_of(apps: &impl Apps, domain: &str) -> Result<Option<Site>, Untold> {
    let texts = apps.texts(&format!("{RECORD}.{domain}")).await?;
    // Of two records, neither is the one to go by.
    let [text] = texts.as_slice() else {
        return Ok(None);
    };
    let Some((app, space)) = text.trim().split_once('.') else {
        return Ok(None);
    };
    let Ok(app) = app.parse::<AppName>() else {
        return Ok(None);
    };
    if !is_label(space.as_bytes()) {
        return Ok(None);
    }
    let listed = listed(apps, (space, &app)).await?;
    let agrees = listed
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(domain));
    Ok(agrees.then(|| (space.to_owned(), app)))
}

/// What `app` of `space` answers to a `GET` of [`LISTED`], in lines:
/// none when it lists nothing, or has no handler to ask.
async fn listed(apps: &impl Apps, (space, app): (&str, &AppName)) -> Result<String, Untold> {
    let uri = Uri::from_static(LISTED);
    let visit = Visit::hosted(space.to_owned(), app.clone().into(), &uri);
    let id = match visit.met(apps).await {
        Some((id, faced)) if faced.face() == Face::Handler => id,
        _ => return Ok(String::new()),
    };
    let headers = HeaderMap::new();
    let call = visit
        .clone()
        .call(&Method::GET, &headers, Vec::new())
        .map_err(|_| Untold)?;
    let answer = Answer::visited(called(apps, (id, call), &Tab::default()).await);
    let head = (&Method::GET, &headers);
    let (status, body) = visit.sent(apps, id, head, answer).await.into_text();
    if status.is_server_error() {
        return Err(Untold);
    }
    Ok(if status == StatusCode::OK {
        body
    } else {
        String::new()
    })
}

#[cfg(test)]
mod tests {
    use super::{Domains, FOUND_FOR, MOST_KNOWN, Told, domain};

    #[test]
    fn domains_found_to_be_no_apps_make_room_for_others_once_too_many_are_known() {
        let domains = Domains::default();
        let known = |name: &str| domains.known(name).is_some();
        let find = |name: &str, app: Option<&str>| {
            let site = app.map(|app| ("games".to_owned(), app.parse().unwrap()));
            let told = Told::lasting(site, FOUND_FOR);
            *domains.known(name).unwrap().told.lock() = Some(told);
        };
        find("missed.example", None);
        for each in 2..MOST_KNOWN {
            find(&format!("d{each}.example"), Some("site"));
        }
        let missed = |name: &str| {
            let told = domains.known(name).and_then(|domain| domain.told());
            told.is_some_and(|told| told.site.is_none())
        };
        assert!(missed("missed.example"), "there is room yet");
        assert!(known("looked-at.example"));
        assert!(known("another.example"), "in the place of the missed one");
        assert!(!known("missed.example"), "the others are apps', or may be");
        assert!(known("d2.example") && known("looked-at.example"));
    }

    #[test]
    fn a_host_names_a_domain_unless_it_is_an_address_or_the_servers() {
        let hosting = "https://apps.example".parse().unwrap();
        let longest = format!("{}.example", ["a"; 119].join("."));
        assert_eq!(longest.len(), 245, "`_oleaph.` before it makes 253");
        for (named, domain_of) in [
            ("shop.example", Some("shop.example")),
            ("shop.example:8080", Some("shop.example")),
            ("xn--p8j.xn--q9jyb4c", Some("xn--p8j.xn--q9jyb4c")),
            ("apps.example", None),
            ("site.games.apps.example", None),
            ("myapps.example", Some("myapps.example")),
            ("localhost:8080", None),
            ("127.0.0.1:8080", None),
            ("[::1]:8080", None),
            ("shop..example", None),
            ("-shop.example", None),
            ("shop-.example", None),
            ("sh_op.example", None),
            ("", None),
            (&longest, Some(longest.as_str())),
            (&format!("a{longest}"), None),
            (
                &format!("{}.example", "a".repeat(63)),
                Some(format!("{}.example", "a".repeat(63)).as_str()),
            ),
            (&format!("{}.example", "a".repeat(64)), None),
        ] {
            assert_eq!(domain(named, &hosting), domain_of, "{named}");
        }
    }
}
