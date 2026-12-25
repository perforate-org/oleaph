//! A bucket at an S3 server elsewhere.

use std::fmt;
use std::io;
use std::str::FromStr;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{HOST, HeaderMap, HeaderValue, RANGE};
use hyper::{Method, Request, StatusCode, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rustls::{ClientConfig, RootCertStore};
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

use crate::s3::sigv4::{Signed, listed};
use crate::s3::text::{aws_encode, unxml};

/// How long a server may take to answer a request with no body, and between
/// one piece of its answer and the next.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long each whole MiB of a request's body may take to send, besides.
const SENDING: Duration = Duration::from_secs(1);

/// How long a request with a body of `len` bytes may go unanswered.
fn patience(len: usize) -> Duration {
    let mebibytes = u32::try_from(len >> 20).unwrap_or(u32::MAX);
    PATIENCE.saturating_add(SENDING.saturating_mul(mebibytes))
}

/// How long to wait before each time a request is sent again, when it
/// failed for a reason that may pass.
const PAUSES: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(400),
    Duration::from_millis(1_600),
    Duration::from_millis(6_400),
];

/// The region a request is for unless told, which servers other than AWS
/// take whatever theirs is.
const REGION: &str = "us-east-1";

/// Where a bucket is, and which of its objects are meant:
/// `https://<host>/<bucket>[/<prefix>]`.
///
/// ```
/// use oleaph_objects::s3::Address;
///
/// let address: Address = "https://s3.example.com/backups/db".parse()?;
/// assert_eq!(address.to_string(), "https://s3.example.com/backups/db/");
/// assert!("s3://backups".parse::<Address>().is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The server: scheme, host and port.
    server: String,
    host: String,
    bucket: String,
    /// What the keys of the objects start with: nothing, or it ends in a
    /// `/`.
    prefix: String,
}

/// A text that is no [`Address`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `https://<host>/<bucket>[/<prefix>]`")]
#[non_exhaustive]
pub struct NotAnAddress;

impl FromStr for Address {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        let uri: Uri = text.parse().map_err(|_| NotAnAddress)?;
        let scheme = uri.scheme_str().ok_or(NotAnAddress)?;
        let host = uri.authority().ok_or(NotAnAddress)?.as_str();
        // An address holds no password: it stands in command lines.
        if !matches!(scheme, "http" | "https") || host.contains('@') || uri.query().is_some() {
            return Err(NotAnAddress);
        }
        let mut names = uri.path().split('/').filter(|name| !name.is_empty());
        let bucket = names.next().ok_or(NotAnAddress)?.to_owned();
        let prefix = names.fold(String::new(), |prefix, name| prefix + name + "/");
        let plain = |name: &str| name.chars().all(|sign| !matches!(sign, '%' | '&' | '+'));
        if !plain(&bucket) || !plain(&prefix) {
            return Err(NotAnAddress);
        }
        Ok(Self {
            server: format!("{scheme}://{host}"),
            host: host.to_owned(),
            bucket,
            prefix,
        })
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.server, self.bucket, self.prefix)
    }
}

/// The access key requests are signed with.
///
/// Its text is `<id> <secret> [<region>]`: the region only for a server
/// that asks for its own, as AWS does.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    id: String,
    secret: String,
    region: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("id", &self.id)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// A text that is no [`Credentials`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `<id> <secret> [<region>]`")]
#[non_exhaustive]
pub struct Illegible;

impl FromStr for Credentials {
    type Err = Illegible;

    fn from_str(text: &str) -> Result<Self, Illegible> {
        let mut words = text.split_whitespace().map(str::to_owned);
        let (Some(id), Some(secret), region, None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(Illegible);
        };
        Ok(Self {
            id,
            secret,
            region: region.unwrap_or_else(|| REGION.to_owned()),
        })
    }
}

/// What [`Remote::list`] found under a prefix, up to the next `/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Listing {
    /// The objects, in order: their keys without the prefix, and when each
    /// was put last, to the second.
    pub objects: Vec<(String, SystemTime)>,
    /// What stands before the `/` of the others, in order.
    pub folders: Vec<String>,
}

/// The objects of a bucket at an S3 server elsewhere, under a prefix.
///
/// Each call waits for the server, from a thread that may block: requests
/// run on a thread of its own. One that fails for a reason that may pass,
/// such as a lost connection or an overloaded server, is sent again a few
/// times.
#[derive(Debug)]
pub struct Remote {
    address: Address,
    credentials: Credentials,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    /// There until it is dropped.
    runtime: Option<Runtime>,
}

/// A request to a bucket.
#[derive(Debug)]
struct Wanted {
    method: Method,
    /// The key, prefix and all: none for the bucket itself.
    key: String,
    query: String,
    /// The bytes of the object that are meant, as `Range` says it, unless it
    /// is all of them.
    range: Option<String>,
    body: Bytes,
}

/// What a server answered.
type Answer = (StatusCode, Vec<u8>);

impl Remote {
    /// The objects at `address`, reached with `credentials`.
    ///
    /// # Errors
    ///
    /// When its thread cannot start, or TLS refuses its configuration.
    pub fn new(address: Address, credentials: Credentials) -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("s3")
            .enable_all()
            .build()?;
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let config = ClientConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(config)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            address,
            credentials,
            client: Client::builder(TokioExecutor::new()).build(connector),
            runtime: Some(runtime),
        })
    }

    /// Where the object `key` is.
    #[must_use]
    pub fn place(&self, key: &str) -> String {
        format!("{}{key}", self.address)
    }

    /// Puts `body` as `key`, in place of what was there.
    ///
    /// # Errors
    ///
    /// When the server cannot be reached, or refuses.
    pub fn put(&self, key: &str, body: &[u8]) -> io::Result<()> {
        let wanted = self.wanted(Method::PUT, key, body);
        match self.ask(&wanted)? {
            (status, _) if status.is_success() => Ok(()),
            answer => Err(self.refused(&wanted, &answer)),
        }
    }

    /// The bytes of `key`, if it is there.
    ///
    /// # Errors
    ///
    /// Those of [`Remote::put`].
    pub fn get(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let wanted = self.wanted(Method::GET, key, &[]);
        match self.ask(&wanted)? {
            (status, body) if status.is_success() => Ok(Some(body)),
            // A bucket that is not there is no object that is not.
            (StatusCode::NOT_FOUND, body) if tag(&text(&body), "Code") == Some("NoSuchKey") => {
                Ok(None)
            }
            answer => Err(self.refused(&wanted, &answer)),
        }
    }

    /// The bytes of `key` from `start` on, `len` of them or as many as there
    /// are, if it is there.
    ///
    /// # Errors
    ///
    /// Those of [`Remote::put`].
    pub fn part(&self, key: &str, (start, len): (u64, u64)) -> io::Result<Option<Vec<u8>>> {
        let Some(more) = len.checked_sub(1) else {
            return Ok(self.holds(key)?.then(Vec::new));
        };
        let last = start.saturating_add(more);
        let wanted = Wanted {
            range: Some(format!("bytes={start}-{last}")),
            ..self.wanted(Method::GET, key, &[])
        };
        match self.ask(&wanted)? {
            (StatusCode::PARTIAL_CONTENT, body) => Ok(Some(body)),
            // It ends before.
            (StatusCode::RANGE_NOT_SATISFIABLE, _) => Ok(Some(Vec::new())),
            (StatusCode::NOT_FOUND, body) if tag(&text(&body), "Code") == Some("NoSuchKey") => {
                Ok(None)
            }
            // A server that knows no ranges answers with all of it, which
            // whoever asks for a part of a large object must hear of.
            answer => Err(self.refused(&wanted, &answer)),
        }
    }

    /// Whether `key` is there.
    ///
    /// # Errors
    ///
    /// Those of [`Remote::put`].
    pub fn holds(&self, key: &str) -> io::Result<bool> {
        let wanted = self.wanted(Method::HEAD, key, &[]);
        match self.ask(&wanted)? {
            (status, _) if status.is_success() => Ok(true),
            (StatusCode::NOT_FOUND, _) => Ok(false),
            answer => Err(self.refused(&wanted, &answer)),
        }
    }

    /// Removes `key`, if it is there.
    ///
    /// # Errors
    ///
    /// Those of [`Remote::put`].
    pub fn remove(&self, key: &str) -> io::Result<()> {
        let wanted = self.wanted(Method::DELETE, key, &[]);
        match self.ask(&wanted)? {
            (status, _) if status.is_success() => Ok(()),
            (StatusCode::NOT_FOUND, body) if tag(&text(&body), "Code") == Some("NoSuchKey") => {
                Ok(())
            }
            answer => Err(self.refused(&wanted, &answer)),
        }
    }

    /// The objects whose keys start with `prefix`, up to the next `/`.
    ///
    /// # Errors
    ///
    /// Those of [`Remote::put`], and when the answer is no listing.
    pub fn list(&self, prefix: &str) -> io::Result<Listing> {
        let whole = format!("{}{prefix}", self.address.prefix);
        let mut listing = Listing::default();
        let mut next: Option<String> = None;
        loop {
            let mut query = format!(
                "?delimiter=%2F&list-type=2&prefix={}",
                aws_encode(whole.as_bytes())
            );
            if let Some(token) = &next {
                query.push_str("&continuation-token=");
                query.push_str(&aws_encode(token.as_bytes()));
            }
            let wanted = Wanted {
                method: Method::GET,
                key: String::new(),
                query,
                range: None,
                body: Bytes::new(),
            };
            let answer = self.ask(&wanted)?;
            if !answer.0.is_success() {
                return Err(self.refused(&wanted, &answer));
            }
            let page = text(&answer.1);
            next = listing
                .extend(&page, &whole)
                .ok_or_else(|| self.failed(&wanted, "the answer is no listing"))?;
            if next.is_none() {
                return Ok(listing);
            }
        }
    }

    fn wanted(&self, method: Method, key: &str, body: &[u8]) -> Wanted {
        Wanted {
            method,
            key: format!("{}{key}", self.address.prefix),
            query: String::new(),
            range: None,
            body: Bytes::copy_from_slice(body),
        }
    }

    /// What the server answers `wanted`, sent again while it fails for a
    /// reason that may pass.
    fn ask(&self, wanted: &Wanted) -> io::Result<Answer> {
        let mut pauses = PAUSES.iter();
        loop {
            let answered = self.send(wanted);
            let may_pass = answered.as_ref().map_or(true, |(status, _)| {
                status.is_server_error() || *status == StatusCode::TOO_MANY_REQUESTS
            });
            match pauses.next() {
                Some(pause) if may_pass => std::thread::sleep(*pause),
                Some(_) | None => return answered,
            }
        }
    }

    /// Sends `wanted` once: what the server answers.
    fn send(&self, wanted: &Wanted) -> io::Result<Answer> {
        let request = self.request(wanted)?;
        let answering = self.client.request(request);
        let sending = patience(wanted.body.len());
        let answering = async move {
            let response = timeout(sending, answering).await?;
            let response = response.map_err(io::Error::other)?;
            let status = response.status();
            let mut answer = response.into_body();
            let mut body = Vec::new();
            while let Some(frame) = timeout(PATIENCE, answer.frame()).await? {
                let frame = frame.map_err(io::Error::other)?;
                body.extend_from_slice(frame.data_ref().map_or(&[], |piece| piece));
            }
            Ok((status, body))
        };
        let (answered, answer) = mpsc::sync_channel(1);
        let runtime = self.runtime.as_ref();
        let _asking = runtime.map(|runtime| {
            runtime.spawn(async move {
                // Whoever asked waits until it is here.
                let _heard = answered.send(answering.await);
            })
        });
        answer
            .recv()
            .map_err(io::Error::other)?
            .map_err(|error: io::Error| self.failed(wanted, &causes(&error)))
    }

    /// `wanted` as it is sent, signed.
    fn request(&self, wanted: &Wanted) -> io::Result<Request<Full<Bytes>>> {
        let names = std::iter::once(self.address.bucket.as_str())
            .chain(wanted.key.split('/').filter(|_| !wanted.key.is_empty()));
        let path = names.fold(String::new(), |path, name| {
            path + "/" + &aws_encode(name.as_bytes())
        });
        let uri: Uri = format!("{}{path}{}", self.address.server, wanted.query)
            .parse()
            .map_err(io::Error::other)?;
        let mut headers = HeaderMap::new();
        let host = HeaderValue::from_str(&self.address.host).map_err(io::Error::other)?;
        let _host = headers.insert(HOST, host);
        if let Some(range) = &wanted.range {
            let range = HeaderValue::from_str(range).map_err(io::Error::other)?;
            let _range = headers.insert(RANGE, range);
        }
        let Credentials { id, secret, region } = &self.credentials;
        Signed::sign(
            (id, secret, region),
            (&wanted.method, &uri, &mut headers),
            &wanted.body,
            SystemTime::now(),
        )
        .map_err(|_| self.failed(wanted, "it cannot be signed"))?;
        let mut request = Request::builder()
            .method(wanted.method.clone())
            .uri(uri)
            .body(Full::new(wanted.body.clone()))
            .map_err(io::Error::other)?;
        *request.headers_mut() = headers;
        Ok(request)
    }

    /// The error for `wanted`, which the server refused with `answer`.
    fn refused(&self, wanted: &Wanted, (status, body): &Answer) -> io::Error {
        let body = text(body);
        let said = [tag(&body, "Code"), tag(&body, "Message")];
        let said: Vec<&str> = said.into_iter().flatten().collect();
        self.failed(wanted, &format!("{status} {}", said.join(": ")))
    }

    fn failed(&self, wanted: &Wanted, reason: &str) -> io::Error {
        let Address { server, bucket, .. } = &self.address;
        io::Error::other(format!(
            "{} {server}/{bucket}/{}: {reason}",
            wanted.method, wanted.key
        ))
    }
}

impl Drop for Remote {
    /// Leaves its thread to end by itself, as a thread that must not block
    /// may drop it.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Listing {
    /// Adds the page `xml` of the listing of `prefix`: the token of the next
    /// page, if there is one, or `None` when it is no page of a listing.
    #[expect(clippy::option_option, reason = "no listing, and no next page")]
    fn extend(&mut self, xml: &str, prefix: &str) -> Option<Option<String>> {
        let truncated = tag(xml, "IsTruncated")?;
        let bare = |key: &str| unxml(key).strip_prefix(prefix).map(str::to_owned);
        for object in tags(xml, "Contents") {
            let put = listed(tag(object, "LastModified")?)?;
            self.objects.push((bare(tag(object, "Key")?)?, put));
        }
        for folder in tags(xml, "CommonPrefixes") {
            let folder = bare(tag(folder, "Prefix")?)?;
            self.folders.push(folder.trim_end_matches('/').to_owned());
        }
        match truncated {
            "true" => tag(xml, "NextContinuationToken").map(|token| Some(unxml(token))),
            _ => Some(None),
        }
    }
}

/// `body` as text.
fn text(body: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(body)
}

/// What stands in the first `<name>` of `xml`.
fn tag<'xml>(xml: &'xml str, name: &str) -> Option<&'xml str> {
    tags(xml, name).next()
}

/// What stands in each `<name>` of `xml`, none of which holds another.
fn tags<'xml>(xml: &'xml str, name: &str) -> impl Iterator<Item = &'xml str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let (_, after) = rest.split_once(&open)?;
        let (inside, after) = after.split_once(&close)?;
        rest = after;
        Some(inside)
    })
}

/// `error` and what caused it, in words.
fn causes(error: &dyn std::error::Error) -> String {
    std::iter::successors(error.source(), |cause| cause.source())
        .fold(error.to_string(), |said, cause| format!("{said}: {cause}"))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{Address, Credentials, Illegible, Listing, NotAnAddress, causes, patience};

    #[test]
    fn an_address_names_a_bucket_and_a_prefix() {
        for (text, read) in [
            ("https://h/b", "https://h/b/"),
            ("https://h/b/", "https://h/b/"),
            ("http://[::1]:9000/b/c//d", "http://[::1]:9000/b/c/d/"),
        ] {
            let address: Address = text.parse().unwrap();
            assert_eq!(address.to_string(), read);
            assert_eq!(address.to_string().parse(), Ok(address), "reads back");
        }
        for bad in [
            "",
            "/b",
            "h/b",
            "https://h",
            "https://h/",
            "s3://b/c",
            "https://me:secret@h/b",
            "https://h/b?c",
            "https://h/b%20c",
            "https://h/b/c+d",
        ] {
            assert_eq!(bad.parse::<Address>(), Err(NotAnAddress), "{bad}");
        }
    }

    #[test]
    fn credentials_do_not_show_their_secret() {
        let read = |text: &str| text.parse::<Credentials>();
        let known = read("ME hush\n").unwrap();
        assert_eq!(read(" ME\thush us-east-1 "), Ok(known.clone()));
        assert_ne!(read("ME hush eu-west-1"), Ok(known.clone()));
        let shown = format!("{known:?}");
        assert!(
            shown.contains("ME") && !shown.contains("hush"),
            "a key without its secret: {shown}"
        );
        for bad in ["", "ME", "ME hush us-east-1 more"] {
            assert_eq!(read(bad), Err(Illegible), "{bad}");
        }
    }

    #[test]
    fn a_listing_is_read_page_by_page() {
        let mut listing = Listing::default();
        let first = "<?xml version=\"1.0\"?><ListBucketResult><Name>b</Name><Prefix>p&amp;q/</Prefix>\
            <IsTruncated>true</IsTruncated><Contents><Key>p&amp;q/a</Key>\
            <LastModified>1970-01-02T00:00:01.500Z</LastModified><ETag>&quot;x&quot;</ETag></Contents>\
            <Contents><Key>p&amp;q/b&amp;lt;</Key><LastModified>1970-01-01T00:00:00Z</LastModified>\
            </Contents><NextContinuationToken>1&#34;2</NextContinuationToken></ListBucketResult>";
        let next = listing.extend(first, "p&q/");
        assert_eq!(next, Some(Some("1\"2".to_owned())));
        let second = "<ListBucketResult><IsTruncated>false</IsTruncated><CommonPrefixes>\
            <Prefix>p&amp;q/c/</Prefix></CommonPrefixes></ListBucketResult>";
        assert_eq!(listing.extend(second, "p&q/"), Some(None), "the last");
        let later = UNIX_EPOCH + Duration::from_secs(24 * 60 * 60 + 1);
        let objects = [("a".to_owned(), later), ("b&lt;".to_owned(), UNIX_EPOCH)];
        assert_eq!(listing.objects, objects);
        assert_eq!(listing.folders, ["c"]);
        for bad in [
            "<html>hello</html>",
            "<IsTruncated>true</IsTruncated>",
            "<IsTruncated>false</IsTruncated><Contents><Key>q</Key></Contents>",
            "<IsTruncated>false</IsTruncated><CommonPrefixes><Prefix>q/</Prefix></CommonPrefixes>",
        ] {
            assert_eq!(listing.extend(bad, "p&q/"), None, "{bad}");
        }
    }

    #[test]
    fn a_large_body_has_the_time_it_takes() {
        assert_eq!(patience((1 << 20) - 1), Duration::from_secs(60));
        assert_eq!(patience(256 << 20), Duration::from_secs(60 + 256));
    }

    #[test]
    fn an_error_says_what_caused_it() {
        let deep = std::io::Error::other(NotAnAddress);
        assert_eq!(causes(&deep), NotAnAddress.to_string());
    }
}
