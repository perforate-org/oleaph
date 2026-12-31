//! A page that may be served again, and what it was drawn from.

mod stored;

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::StatusCode;
use hyper::body::Bytes;
use hyper::header::{ACCEPT_ENCODING, HeaderMap, IF_NONE_MATCH};
use oleaph_coding::{Accepted, Coding, Packed};
use oleaph_storage::{
    CDN_CACHE_CONTROL, DRAWN_BY, Digest, Header, KEPT_WHILE, KEPT_WHILE_READ, drawn_by,
};
use tokio::time::Instant;

pub(crate) use self::stored::{decode, encode};
use super::Address;
use crate::Apps;
use crate::answer::{Answer, REQUEST, names};
use crate::pages::watched::Remains;

/// The most keys a page may name in [`KEPT_WHILE`]: each is read before the
/// page is served again.
const MOST_KEYS: usize = 128;

/// The least a body takes to be packed: one that goes in one packet with its
/// headers comes no sooner in fewer bytes.
const PACKED: usize = 1024;

/// What a request says of how it is to be answered with a page.
#[derive(Debug, Clone)]
pub(crate) struct Reader<'headers> {
    /// Its `If-None-Match`: what the browser has.
    unless: Option<&'headers str>,
    accepted: Accepted<'headers>,
}

impl<'headers> Reader<'headers> {
    /// What `headers` say.
    pub(super) fn of(headers: &'headers HeaderMap) -> Self {
        let unless = headers.get(IF_NONE_MATCH);
        let accepted = headers.get_all(ACCEPT_ENCODING).iter();
        Self {
            unless: unless.and_then(|unless| unless.to_str().ok()),
            accepted: Accepted::of(accepted.filter_map(|value| value.to_str().ok())),
        }
    }
}

/// The body of a page.
#[derive(Debug, PartialEq, Eq)]
enum Body {
    /// As it was drawn.
    Plain(Bytes),
    /// In Brotli, which nearly every browser takes. For one that does not it
    /// is read back each time, in about a hundredth of the time it takes to
    /// draw.
    Packed(Packed),
}

/// A page an app drew, and said may be kept.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Page {
    status: StatusCode,
    headers: Vec<Header>,
    body: Body,
    /// Its `ETag`.
    tag: String,
    /// The version of the app that drew it.
    by: Vec<u8>,
    while_: While,
    lasts: Lasts,
    /// How old it was at `drawn`: none, unless it was read from disk then.
    before: Duration,
    drawn: Instant,
}

/// A key within an app's area, and the value it held, if any.
type Held = (Vec<u8>, Option<Vec<u8>>);

/// What a page was drawn from, as far as that is to be as it was.
#[derive(Debug)]
enum While {
    /// The keys of the app that are to hold what they held.
    Keys(Vec<Held>),
    /// All that was read to draw it.
    Read(Arc<dyn Remains>),
    /// The same, of which nobody tells whether it changed.
    Unwatched,
}

impl PartialEq for While {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Keys(keys), Self::Keys(others)) => keys == others,
            (Self::Read(read), Self::Read(other)) => Arc::ptr_eq(read, other),
            (Self::Unwatched, Self::Unwatched) => true,
            (Self::Keys(_) | Self::Read(_) | Self::Unwatched, _) => false,
        }
    }
}

impl Eq for While {}

impl While {
    /// The keys that it names.
    fn keys(&self) -> &[Held] {
        match self {
            Self::Keys(keys) => keys,
            Self::Read(_) | Self::Unwatched => &[],
        }
    }
}

/// How long a page may be served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lasts {
    /// As long as what it was drawn from holds.
    Holding,
    /// For so long, and for so long after while it is drawn again.
    For { fresh: Duration, stale: Duration },
}

/// Whether what a page was drawn from is as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// It is.
    Yes,
    /// It is not, or nobody could tell.
    No,
}

/// What may be done with a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// It may be served.
    Good,
    /// It may be served while it is drawn again.
    Old,
    /// It is to be drawn again first.
    Gone,
}

/// What came of having a handler draw a page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Drawn {
    /// A page that may be kept.
    Page(Arc<Page>),
    /// One that may be kept if somebody tells once what it was drawn from
    /// changes, which nobody does.
    Unwatched(Arc<Page>),
    /// An answer that may not be.
    Passing(Answer),
    /// The handler failed, or did not run: a page kept is still better.
    Failed(Answer),
}

impl Drawn {
    /// Whether [`Drawn::packed`] may take a while.
    pub(crate) fn is_long(&self) -> bool {
        match self {
            Self::Page(page) => page.is_packable(),
            Self::Unwatched(_) | Self::Passing(_) | Self::Failed(_) => false,
        }
    }

    /// The same, a page that may be kept in fewer bytes, if it shrinks.
    pub(crate) fn packed(self) -> Self {
        match self {
            Self::Page(page) => Self::Page(
                Arc::try_unwrap(page).map_or_else(|shared| shared, |page| Arc::new(page.packed())),
            ),
            other @ (Self::Unwatched(_) | Self::Passing(_) | Self::Failed(_)) => other,
        }
    }

    /// What `answer`, of a handler asked for a page now, is, where `read` tells
    /// whether what it read changed, if anything does.
    pub(crate) fn of(answer: Answer, read: Option<Arc<dyn Remains>>) -> Self {
        let (status, headers, body) = match answer.into_visited() {
            Ok(visited) => visited,
            Err(other) => return Self::Failed(other),
        };
        if status.is_server_error() {
            return Self::Failed(Answer::responded(status, headers, body));
        }
        match Saying::of(status, &headers) {
            Some(saying) => {
                let page = saying.page((status, headers, body), read);
                let is_told = page.while_ != While::Unwatched;
                let kept = if is_told { Self::Page } else { Self::Unwatched };
                kept(Arc::new(page))
            }
            None => Self::Passing(Answer::responded(status, headers, body)),
        }
    }
}

/// What a response says of how it may be kept.
struct Saying {
    by: Vec<u8>,
    while_: Named,
    lasts: Lasts,
}

/// What a response says is to be as it was for it to be kept.
enum Named {
    /// These keys.
    Keys(Vec<Held>),
    /// All that was read for it.
    Read,
}

impl Named {
    /// What `headers` say in [`KEPT_WHILE`], if they are not malformed.
    fn of(headers: &[Header]) -> Option<Self> {
        let items = listed(headers, KEPT_WHILE)?;
        // Whatever else it names was read too, or is of no matter.
        if items.contains(&KEPT_WHILE_READ) {
            return Some(Self::Read);
        }
        let keys = items.into_iter().filter(|item| !item.is_empty()).map(held);
        let keys = keys.collect::<Option<Vec<_>>>()?;
        (keys.len() <= MOST_KEYS).then_some(Self::Keys(keys))
    }

    /// Whether it says nothing.
    const fn is_empty(&self) -> bool {
        match self {
            Self::Keys(keys) => keys.is_empty(),
            Self::Read => false,
        }
    }
}

impl Saying {
    /// What `headers`, of a response of `status`, say, if it may be kept.
    /// One that sets a cookie, or that differs with more of a request than
    /// its address, is for whoever asked for it.
    fn of(status: StatusCode, headers: &[Header]) -> Option<Self> {
        let lasting = matches!(
            status,
            StatusCode::OK
                | StatusCode::MOVED_PERMANENTLY
                | StatusCode::PERMANENT_REDIRECT
                | StatusCode::NOT_FOUND
                | StatusCode::GONE
        );
        let alike = |field: &str| field.is_empty() || field.eq_ignore_ascii_case("accept-encoding");
        if !lasting
            || valued(headers, "set-cookie").next().is_some()
            || !listed(headers, "vary")?.into_iter().all(alike)
        {
            return None;
        }
        let while_ = Named::of(headers)?;
        let lasts = Lasts::of(&listed(headers, CDN_CACHE_CONTROL)?, &while_)?;
        Some(Self {
            by: valued(headers, DRAWN_BY).next()?.to_vec(),
            while_,
            lasts,
        })
    }

    /// The page of a status, headers and a body, drawn now, where `read` tells
    /// whether what it was drawn from changed, if anything does. A browser that
    /// keeps it asks each time whether it is the newest, unless the app says
    /// otherwise.
    fn page(
        self,
        (status, mut headers, body): (StatusCode, Vec<Header>, Bytes),
        read: Option<Arc<dyn Remains>>,
    ) -> Page {
        // What tells the node alone, and the number of the request it was drawn
        // for, which is not that of those it is served to.
        let number = REQUEST;
        let said = [CDN_CACHE_CONTROL, KEPT_WHILE, DRAWN_BY, number.as_str()];
        headers.retain(|(name, _)| !said.iter().any(|said| name.eq_ignore_ascii_case(said)));
        if valued(&headers, "cache-control").next().is_none() {
            headers.push(("cache-control".into(), b"no-cache".to_vec()));
        }
        let given = valued(&headers, "etag").next();
        let given = given.and_then(|tag| String::from_utf8(tag.to_vec()).ok());
        let tag = given.unwrap_or_else(|| {
            let tag = format!("\"{}\"", drawn_by(Digest::of(&body)));
            headers.push(("etag".into(), tag.as_bytes().to_vec()));
            tag
        });
        Page {
            status,
            headers,
            body: Body::Plain(body),
            tag,
            by: self.by,
            while_: match self.while_ {
                Named::Keys(keys) => While::Keys(keys),
                Named::Read => read.map_or(While::Unwatched, While::Read),
            },
            lasts: self.lasts,
            before: Duration::ZERO,
            drawn: Instant::now(),
        }
    }
}

impl Lasts {
    /// How long the directives of [`CDN_CACHE_CONTROL`] let a page be kept,
    /// if at all, when it is also to be kept only while what `while_` names
    /// is as it was.
    fn of(directives: &[&str], while_: &Named) -> Option<Self> {
        let denies = |name: &&str| ["no-store", "no-cache", "private"].contains(name);
        if directives.iter().any(denies) {
            return None;
        }
        let seconds = |name: &str| {
            let mut values = directives.iter();
            let value = values.find_map(|directive| directive.strip_prefix(name))?;
            Some(Duration::from_secs(value.parse().ok()?))
        };
        let Some(fresh) = seconds("max-age=") else {
            return (!while_.is_empty()).then_some(Self::Holding);
        };
        let stale = seconds("stale-while-revalidate=").unwrap_or_default();
        (!fresh.is_zero() || !stale.is_zero()).then_some(Self::For { fresh, stale })
    }
}

impl Page {
    /// Whether it is worth trying to pack: it is of some length, and the app
    /// neither chose a coding of its own nor forbade any.
    fn is_packable(&self) -> bool {
        let Body::Plain(body) = &self.body else {
            return false;
        };
        let kept_so = |(name, value): &Header| {
            let forbids = name.eq_ignore_ascii_case("cache-control")
                && String::from_utf8_lossy(value)
                    .to_ascii_lowercase()
                    .contains("no-transform");
            forbids || name.eq_ignore_ascii_case("content-encoding")
        };
        body.len() >= PACKED && !self.headers.iter().any(kept_so)
    }

    /// The same page in fewer bytes, if it shrinks. Its `ETag` is weak then:
    /// it names the page, in whatever coding it is sent.
    fn packed(mut self) -> Self {
        let Body::Plain(body) = &self.body else {
            return self;
        };
        let Some(packed) = self.is_packable().then(|| Packed::of(body)).flatten() else {
            return self;
        };
        self.body = Body::Packed(packed);
        if !self.tag.starts_with("W/") {
            self.tag.insert_str(0, "W/");
        }
        self.headers.retain(|(name, _)| {
            !["etag", "vary"]
                .iter()
                .any(|said| name.eq_ignore_ascii_case(said))
        });
        self.headers
            .push(("etag".into(), self.tag.as_bytes().to_vec()));
        // A page kept varies by nothing else.
        self.headers
            .push(("vary".into(), b"accept-encoding".to_vec()));
        self
    }

    /// Whether the version of the app that drew the page is installed, and
    /// the keys it names hold what they held, as `apps` tells now.
    pub(super) async fn check(&self, apps: &impl Apps, address: &Address) -> Holds {
        let held = match &self.while_ {
            While::Keys(held) => held,
            // Which version of the app is installed was read too.
            While::Read(read) if read.remains().await => return Holds::Yes,
            While::Read(_) | While::Unwatched => return Holds::No,
        };
        let keys = held.iter().map(|(key, _)| key.as_slice());
        match address.standing(apps, keys).await {
            Ok(told) if told.is(&self.by, held.iter().map(|(_, value)| value)) => Holds::Yes,
            Ok(_) | Err(_) => Holds::No,
        }
    }

    /// What may be done with the page now, given whether what it was drawn
    /// from `holds`.
    pub(super) fn fit(&self, holds: Holds) -> Fit {
        if holds == Holds::No {
            return Fit::Gone;
        }
        let Lasts::For { fresh, stale } = self.lasts else {
            return Fit::Good;
        };
        let age = self.age();
        if age < fresh {
            Fit::Good
        } else if age < fresh.saturating_add(stale) {
            Fit::Old
        } else {
            Fit::Gone
        }
    }

    /// The page as an answer to what `reader` asked, with `status` as its
    /// `Cache-Status`; that it is what the browser has when that names it.
    pub(super) fn answer(&self, reader: &Reader<'_>, status: &str) -> Answer {
        let mut headers = self.headers.clone();
        headers.push(("cache-status".into(), status.as_bytes().to_vec()));
        if self.status == StatusCode::OK
            && reader.unless.is_some_and(|unless| names(unless, &self.tag))
        {
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
            return Answer::responded(StatusCode::NOT_MODIFIED, headers, Bytes::new());
        }
        let body = match &self.body {
            Body::Plain(body) => body.clone(),
            Body::Packed(packed) => match reader.accepted.best([Coding::Brotli]) {
                Some(coding) => {
                    let coding = coding.name().as_bytes().to_vec();
                    headers.push(("content-encoding".into(), coding));
                    packed.coded()
                }
                None => match packed.whole() {
                    Ok(whole) => whole.into(),
                    Err(error) => {
                        return Answer::why(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
                    }
                },
            },
        };
        Answer::responded(self.status, headers, body)
    }

    /// Whether what it was drawn from is told of only while this node runs.
    pub(super) const fn is_of_this_run(&self) -> bool {
        match self.while_ {
            While::Keys(_) => false,
            While::Read(_) | While::Unwatched => true,
        }
    }

    /// How long ago it was drawn.
    fn age(&self) -> Duration {
        self.before.saturating_add(self.drawn.elapsed())
    }

    /// About how many bytes it takes.
    pub(super) fn size(&self) -> usize {
        let headers = self.headers.iter();
        let headers = headers.map(|(name, value)| name.len().saturating_add(value.len()));
        let held = self.while_.keys().iter();
        let held = held.map(|(key, value)| {
            let value = value.as_ref().map_or(0, Vec::len);
            key.len().saturating_add(value)
        });
        headers
            .chain(held)
            .fold(self.body.size(), usize::saturating_add)
    }
}

impl Body {
    /// How many bytes it takes.
    fn size(&self) -> usize {
        match self {
            Self::Plain(body) => body.len(),
            Self::Packed(packed) => packed.coded().len(),
        }
    }
}

/// The values of the headers called `name` among `headers`.
fn valued<'headers>(
    headers: &'headers [Header],
    name: &str,
) -> impl Iterator<Item = &'headers [u8]> {
    headers
        .iter()
        .filter(move |(named, _)| named.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_slice())
}

/// What the headers called `name` list, separated by commas: `None` when one
/// is not text.
fn listed<'headers>(headers: &'headers [Header], name: &str) -> Option<Vec<&'headers str>> {
    let mut listed = Vec::new();
    for value in valued(headers, name) {
        let value = std::str::from_utf8(value).ok()?;
        listed.extend(value.split(',').map(str::trim));
    }
    Some(listed)
}

/// The key, and the value it is to hold, that an item of [`KEPT_WHILE`]
/// names.
fn held(item: &str) -> Option<Held> {
    let read = |text: &str| URL_SAFE_NO_PAD.decode(text).ok();
    match item.split_once('=') {
        Some((key, value)) => Some((read(key)?, Some(read(value)?))),
        None => Some((read(item)?, None)),
    }
}
