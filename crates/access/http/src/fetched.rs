//! A request for an object of a namespace's bucket, by a voucher: what
//! it asks, and what it is answered.

mod forms;
mod pointed;

pub(crate) use self::pointed::sent;

use hyper::header::{COOKIE, HeaderMap, IF_NONE_MATCH, RANGE};
use hyper::{Method, StatusCode, Uri};
use oleaph_crypto::Principal;
use std::time::SystemTime;

use oleaph_objects::{
    Access, BucketName, Catalog, Claimant, ObjectKey, Refused, Secret, Store, Upload, Vouched,
    Vouchers, When,
};
use oleaph_storage::Header;
use oleaph_web::unescaped_text as text;

use crate::Apps;
use crate::answer::{Answer, names};

/// The path's part, after the namespace, under which a request fetches
/// an object: no app is so named, as an app's name starts with a letter.
const OBJECTS: &str = "_objects";

/// The query's field that holds a voucher's secret, as a link shares it.
pub(crate) const VOUCHER: &str = "voucher";

/// The cookie that holds a voucher's secret, as an app hands one to its
/// pages.
pub(crate) const COOKIE_NAME: &str = "oleaph-voucher";

/// The most secrets a request's cookies are tried for.
const MOST_COOKIES: usize = 4;

/// What every object is answered with, besides what describes it: the
/// browser sniffs no other type than the one it was put with, runs no
/// script it holds in the origin of the apps beside it, and asks again
/// before it uses a copy it keeps.
const GUARDS: [(&str, &str); 4] = [
    ("x-content-type-options", "nosniff"),
    ("content-security-policy", "sandbox; default-src 'none'"),
    ("cache-control", "private, no-cache"),
    ("accept-ranges", "bytes"),
];

/// A request for an object, `/<namespace>/_objects/<bucket>/<key>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetch {
    namespace: String,
    bucket: BucketName,
    key: ObjectKey,
    /// The secrets it carries, the query's first and then its cookies'.
    secrets: Vec<Secret>,
    asked: Asked,
}

/// What a request for an object asks.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// Its body, or the bytes of a range of it, unless the copy whose tag
    /// the request names is still the object; or only what describes it.
    Read {
        range: Option<Ranged>,
        unless: Option<String>,
        bodied: Bodied,
    },
    /// To put it, of a type.
    Write { content_type: String },
}

/// Whether an answer carries the body it describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bodied {
    /// It does: `GET`.
    Body,
    /// It does not: `HEAD`.
    Head,
}

/// The range of a body a `Range` header asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ranged {
    /// From a byte to another, both included, or to the end.
    From(u64, Option<u64>),
    /// The last so many bytes.
    Last(u64),
}

/// Why a request for an object is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unfetched {
    /// Its bucket or key is not one a bucket or an object may have, or
    /// its query holds a field other than [`VOUCHER`], or its range is
    /// not one range of bytes.
    Malformed,
    /// Its method is not `GET`, `HEAD` or `PUT`.
    Method,
}

impl Fetch {
    /// The fetch a request of `method` to `uri` with `headers` asks for,
    /// if its path is under a namespace's [`OBJECTS`].
    ///
    /// # Errors
    ///
    /// As [`Unfetched`] says.
    pub(crate) fn of(
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> Option<Result<Self, Unfetched>> {
        let mut path = uri.path().splitn(5, '/');
        let (Some(""), Some(namespace), Some(OBJECTS), Some(bucket), Some(key)) = (
            path.next(),
            path.next(),
            path.next(),
            path.next(),
            path.next(),
        ) else {
            return None;
        };
        Some(Self::named((namespace, bucket, key), method, uri, headers))
    }

    /// The fetch a request of `method` to `uri` with `headers` asks for at
    /// the origin of an app of `namespace`, if its path is
    /// `/_objects/<bucket>/<key>`: the same as `/<namespace>/_objects/...`
    /// at the server's own, so that a voucher's cookie an app's page sets
    /// goes with its requests.
    pub(crate) fn hosted(
        namespace: &str,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> Option<Result<Self, Unfetched>> {
        let mut path = uri.path().splitn(4, '/');
        let (Some(""), Some(OBJECTS), Some(bucket), Some(key)) =
            (path.next(), path.next(), path.next(), path.next())
        else {
            return None;
        };
        Some(Self::named((namespace, bucket, key), method, uri, headers))
    }

    /// The fetch of the object at `key` in `bucket` of `namespace`, each
    /// percent-encoded, by a request of `method` to `uri` with `headers`.
    fn named(
        (namespace, bucket, key): (&str, &str, &str),
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> Result<Self, Unfetched> {
        let asked = asked(method, headers)?;
        let named = |escaped: &str| text(escaped).ok_or(Unfetched::Malformed);
        let namespace = named(namespace)?;
        let (bucket, key) = object(bucket, key)?;
        let mut secrets = Vec::new();
        for field in uri.query().unwrap_or_default().split('&') {
            match field.split_once('=') {
                Some((VOUCHER, secret)) => {
                    secrets.push(named(secret)?.parse().map_err(|_| Unfetched::Malformed)?);
                }
                None if field.is_empty() => {}
                Some(_) | None => return Err(Unfetched::Malformed),
            }
        }
        secrets.extend(cookies(headers).take(MOST_COOKIES));
        Ok(Self {
            namespace,
            bucket,
            key,
            secrets,
            asked,
        })
    }

    /// The answer `apps` gives it, for `signer`, whoever signed the
    /// request if anyone did, with `body`.
    pub(crate) async fn answer(
        self,
        apps: &impl Apps,
        signer: Option<&Principal>,
        body: Vec<u8>,
    ) -> Answer {
        let Some(namespace) = apps.namespace(&self.namespace).await else {
            return Answer::unnamed(&self.namespace);
        };
        let access = match self.asked {
            Asked::Read { .. } => Access::Read,
            Asked::Write { .. } => Access::Write,
        };
        let catalog = Catalog::new(apps.objects(namespace));
        let vouchers = Vouchers::of(&catalog);
        let at = (&self.bucket, &self.key);
        // Whoever names no voucher asks as anyone.
        let claimants: Vec<Claimant<'_>> = if self.secrets.is_empty() {
            vec![Claimant::Anyone]
        } else {
            let held = |secret| Claimant::Holder(secret, signer);
            self.secrets.iter().map(held).collect()
        };
        let mut refused = Refused::Unvouched;
        for claimant in claimants {
            match vouchers.redeem(at, access, claimant, apps.now()).await {
                Ok(vouched) => {
                    let done = self.asked.done(&vouched, body, apps.now()).await;
                    return done.unwrap_or_else(|why| told(&why));
                }
                Err(why) => refused = why,
            }
        }
        if self.secrets.is_empty() && refused == Refused::Unvouched {
            return unvouched();
        }
        told(&refused)
    }
}

/// The object at `key` in `bucket`, each percent-encoded.
fn object(bucket: &str, key: &str) -> Result<(BucketName, ObjectKey), Unfetched> {
    let named = |escaped: &str| text(escaped).ok_or(Unfetched::Malformed);
    let bucket = named(bucket)?.parse().map_err(|_| Unfetched::Malformed)?;
    let key = named(key)?.parse().map_err(|_| Unfetched::Malformed)?;
    Ok((bucket, key))
}

impl Asked {
    /// The answer to it, of the object `vouched` reaches, with `body`, at
    /// `now`.
    async fn done<S: Store>(
        self,
        vouched: &Vouched<'_, S>,
        body: Vec<u8>,
        now: SystemTime,
    ) -> Result<Answer, Refused> {
        match self {
            Self::Read {
                range,
                unless,
                bodied,
            } => read(vouched, range, unless.as_deref(), bodied).await,
            Self::Write { content_type } => {
                let upload = Upload::of(body).typed(content_type);
                let entry = vouched.put(upload, When::Always, now).await?;
                let tag = entry.etag().to_string();
                Ok(Answer::object(
                    StatusCode::OK,
                    described(&tag, None),
                    Vec::new(),
                ))
            }
        }
    }
}

/// The answer to a read of the object `vouched` reaches, as `range`,
/// `unless` and `bodied` ask.
async fn read<S: Store>(
    vouched: &Vouched<'_, S>,
    range: Option<Ranged>,
    unless: Option<&str>,
    bodied: Bodied,
) -> Result<Answer, Refused> {
    let entry = vouched.get().await?;
    let tag = entry.etag().to_string();
    let mut headers = described(&tag, Some(entry.content_type()));
    if unless.is_some_and(|unless| names(unless, &tag)) {
        return Ok(Answer::object(
            StatusCode::NOT_MODIFIED,
            headers,
            Vec::new(),
        ));
    }
    let size = entry.size();
    let (status, bytes) = match range {
        None => (StatusCode::OK, 0..size),
        Some(range) => {
            let bytes = range.within(size).ok_or(Refused::Outside)?;
            let last = bytes.end.saturating_sub(1);
            let spans = format!("bytes {}-{last}/{size}", bytes.start);
            headers.push(("content-range".into(), spans.into_bytes()));
            (StatusCode::PARTIAL_CONTENT, bytes)
        }
    };
    let body = match bodied {
        Bodied::Body => vouched.read(&entry, bytes).await?,
        Bodied::Head => {
            let length = bytes.end.saturating_sub(bytes.start).to_string();
            headers.push(("content-length".into(), length.into_bytes()));
            Vec::new()
        }
    };
    Ok(Answer::object(status, headers, body))
}

impl Ranged {
    /// The bytes it names of a body of `size` bytes, if it names any.
    fn within(self, size: u64) -> Option<std::ops::Range<u64>> {
        let (start, end) = match self {
            Self::From(start, last) => {
                let end = last.map_or(size, |last| last.saturating_add(1).min(size));
                (start, end)
            }
            Self::Last(count) => (size.saturating_sub(count), size),
        };
        (start < end).then_some(start..end)
    }
}

/// What a request of `method` with `headers` asks of an object.
fn asked(method: &Method, headers: &HeaderMap) -> Result<Asked, Unfetched> {
    let bodied = if method == Method::GET {
        Bodied::Body
    } else if method == Method::HEAD {
        Bodied::Head
    } else if method == Method::PUT {
        let content_type = headers
            .get(hyper::header::CONTENT_TYPE)
            .and_then(|kind| kind.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();
        return Ok(Asked::Write { content_type });
    } else {
        return Err(Unfetched::Method);
    };
    let range = headers
        .get(RANGE)
        .map(|range| {
            range
                .to_str()
                .ok()
                .and_then(ranged)
                .ok_or(Unfetched::Malformed)
        })
        .transpose()?;
    let unless = headers
        .get(IF_NONE_MATCH)
        .and_then(|unless| unless.to_str().ok())
        .map(str::to_owned);
    Ok(Asked::Read {
        range,
        unless,
        bodied,
    })
}

/// The one range of bytes `header` asks for, as `bytes=<first>-<last>`,
/// `bytes=<first>-` or `bytes=-<count>`.
fn ranged(header: &str) -> Option<Ranged> {
    let (first, last) = header.strip_prefix("bytes=")?.split_once('-')?;
    match (first.is_empty(), last.is_empty()) {
        (true, false) => Some(Ranged::Last(last.parse().ok()?)),
        (false, true) => Some(Ranged::From(first.parse().ok()?, None)),
        (false, false) => {
            let (first, last) = (first.parse().ok()?, last.parse().ok()?);
            (first <= last).then_some(Ranged::From(first, Some(last)))
        }
        (true, true) => None,
    }
}

/// The secrets the cookies of `headers` named [`COOKIE_NAME`] hold, those
/// that are secrets.
fn cookies(headers: &HeaderMap) -> impl Iterator<Item = Secret> {
    headers
        .get_all(COOKIE)
        .into_iter()
        .filter_map(|cookie| cookie.to_str().ok())
        .flat_map(|cookie| cookie.split(';'))
        .filter_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == COOKIE_NAME).then(|| value.parse().ok()).flatten()
        })
}

/// The headers that describe an object tagged `tag`, of `content_type`
/// if given, and guard it.
fn described(tag: &str, content_type: Option<&str>) -> Vec<Header> {
    let mut headers: Vec<Header> = GUARDS
        .iter()
        .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()))
        .collect();
    headers.push(("etag".into(), tag.as_bytes().to_vec()));
    if let Some(kind) = content_type {
        headers.push(("content-type".into(), kind.as_bytes().to_vec()));
    }
    headers
}

/// The answer to a request for an object that carries no voucher.
fn unvouched() -> Answer {
    Answer::why(
        StatusCode::UNAUTHORIZED,
        format!(
            "an object is fetched with a voucher: the {VOUCHER} field of the query, or the {COOKIE_NAME} cookie"
        ),
    )
}

/// The answer to a request for an object that is not one, as
/// `unfetched` says.
pub(crate) fn unfetched(unfetched: Unfetched) -> Answer {
    match unfetched {
        Unfetched::Malformed => Answer::why(
            StatusCode::BAD_REQUEST,
            "the bucket or key is not one an object may have, the query holds a field other than voucher, or the range is not one range of bytes"
                .to_owned(),
        ),
        Unfetched::Method => Answer::why(
            StatusCode::METHOD_NOT_ALLOWED,
            "GET and HEAD read an object; PUT puts it".to_owned(),
        ),
    }
}

/// The answer to a request for an object that the catalog refused,
/// as `refused` says.
fn told(refused: &Refused) -> Answer {
    let status = match refused {
        Refused::Unvouched | Refused::Owned => StatusCode::FORBIDDEN,
        Refused::NoSuchKey | Refused::NoSuchBucket => StatusCode::NOT_FOUND,
        Refused::Outside => StatusCode::RANGE_NOT_SATISFIABLE,
        Refused::TooLarge | Refused::MetadataTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        Refused::Precondition => StatusCode::PRECONDITION_FAILED,
        // What a fetch meets only when the catalog holds what it
        // should not, or the store failed.
        Refused::Corrupt
        | Refused::Lost
        | Refused::Store(_)
        | Refused::BucketExists
        | Refused::BucketNotEmpty
        | Refused::NoSuchUpload
        | Refused::InvalidPart
        | Refused::InvalidPartOrder
        | Refused::EntityTooSmall
        | _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Answer::why(status, refused.to_string())
}
