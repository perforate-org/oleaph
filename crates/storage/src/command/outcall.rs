//! Calls out of a shard: an app asks for an HTTP request, and a later
//! command hands the answer to one of its procedures.
//!
//! Applying a command never waits on the world outside, so an outcall is
//! two commands. A call of an app that ends well asks for requests along
//! with its writes; the shard keeps each one in its outbox, under the
//! [`OutcallId`] of the version it was asked at and its place among the
//! call's requests, and so only once the call's writes apply. The
//! shard's leader sends what its outbox holds, and proposes what came
//! back, or why nothing did, as [`Outcalled`]. Applying that takes the
//! request out of the outbox and calls the procedure the app named for
//! the answer, on every replica alike. An answer to a request the outbox
//! no longer holds, as when a new leader sent it again, changes nothing.

use std::fmt;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::install::AppName;
use crate::error::{Error, Result};
use crate::version::Version;

/// What an outcall asks the server to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
}

impl Method {
    const ALL: [Self; 6] = [
        Self::Get,
        Self::Head,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
    ];

    /// Its name in a request line.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    /// Its tag: its place in [`Method::ALL`].
    const fn tag(self) -> u8 {
        match self {
            Self::Get => 0,
            Self::Head => 1,
            Self::Post => 2,
            Self::Put => 3,
            Self::Patch => 4,
            Self::Delete => 5,
        }
    }

    fn of(tag: u8) -> Result<Self, DecodeError> {
        Self::ALL
            .get(usize::from(tag))
            .copied()
            .ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A header's name and value.
pub type Header = (Box<str>, Vec<u8>);

/// An HTTP request an app asks for, and the procedure of the app that
/// takes its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcall {
    method: Method,
    url: Box<str>,
    headers: Vec<Header>,
    body: Vec<u8>,
    limit: u32,
    handler: Box<[u8]>,
    prefixes: Vec<Vec<u8>>,
    context: Vec<u8>,
}

impl Outcall {
    /// `method` to `url`, with no headers or body, whose answer may hold
    /// up to `limit` bytes and goes to the procedure `handler`, which
    /// declares no keys and is given no context.
    #[must_use]
    pub fn new(method: Method, url: &str, limit: u32, handler: &[u8]) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
            limit,
            handler: handler.into(),
            prefixes: Vec::new(),
            context: Vec::new(),
        }
    }

    /// With the headers `headers`.
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<Header>) -> Self {
        self.headers = headers;
        self
    }

    /// With the body `body`.
    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// Its handler declaring the key prefixes `prefixes`.
    #[must_use]
    pub fn with_prefixes(mut self, prefixes: Vec<Vec<u8>>) -> Self {
        self.prefixes = prefixes;
        self
    }

    /// Its handler given `context` along with the answer.
    #[must_use]
    pub fn with_context(mut self, context: Vec<u8>) -> Self {
        self.context = context;
        self
    }

    /// What it asks the server to do.
    #[must_use]
    pub const fn method(&self) -> Method {
        self.method
    }

    /// Where it goes.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The headers it sends.
    #[must_use]
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    /// The body it sends.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The most bytes its answer's body may hold.
    #[must_use]
    pub const fn limit(&self) -> u32 {
        self.limit
    }

    /// Appends `method u8 | url | count u32 | (name | value)* | body |
    /// limit u32 | handler | count u32 | prefix* | context`, each name,
    /// value, url, body, handler, prefix and context length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.push(self.method.tag());
        put_bytes(out, self.url.as_bytes()).map_err(Error::too_large)?;
        put_headers(out, &self.headers)?;
        put_bytes(out, &self.body).map_err(Error::too_large)?;
        out.extend_from_slice(&self.limit.to_le_bytes());
        put_bytes(out, &self.handler).map_err(Error::too_large)?;
        let count = u32::try_from(self.prefixes.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for prefix in &self.prefixes {
            put_bytes(out, prefix).map_err(Error::too_large)?;
        }
        put_bytes(out, &self.context).map_err(Error::too_large)
    }

    /// Reads what [`Outcall::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let method = Method::of(reader.read()?)?;
        let url = text(reader.bytes()?)?;
        let headers = read_headers(reader)?;
        let body = reader.bytes()?.to_vec();
        let limit = reader.read()?;
        let handler = reader.bytes()?.into();
        let mut prefixes = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            prefixes.push(reader.bytes()?.to_vec());
        }
        let context = reader.bytes()?.to_vec();
        Ok(Self {
            method,
            url,
            headers,
            body,
            limit,
            handler,
            prefixes,
            context,
        })
    }
}

/// Which outcall: the version of the call that asked for it, and its place
/// among that call's requests.
///
/// It is the same on every replica, and goes
/// with the request as its `Idempotency-Key`, so that a server that gets
/// it twice, from two leaders in turn, can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutcallId {
    at: Version,
    index: u32,
}

impl OutcallId {
    /// The `index`th request of the call applied at `at`.
    #[must_use]
    pub const fn new(at: Version, index: u32) -> Self {
        Self { at, index }
    }

    /// Appends `at u64 | index u32`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.at.get().to_le_bytes());
        out.extend_from_slice(&self.index.to_le_bytes());
    }

    /// Reads what [`OutcallId::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(Version::new(reader.read()?), reader.read()?))
    }
}

/// `<version>.<index>`.
impl fmt::Display for OutcallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.at.get(), self.index)
    }
}

/// What a server answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    status: u16,
    headers: Vec<Header>,
    body: Vec<u8>,
}

impl Response {
    /// The status `status`, with `headers` and `body`.
    #[must_use]
    pub const fn new(status: u16, headers: Vec<Header>, body: Vec<u8>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }
}

/// Why an outcall brought back no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unanswered {
    /// The server did not answer in time.
    TimedOut,
    /// The namespace does not let its apps call this place.
    Forbidden,
    /// The answer's body held more than the request's limit.
    TooLarge,
    /// The request could not be sent, or its answer read.
    Failed,
}

impl Unanswered {
    const ALL: [Self; 4] = [
        Self::TimedOut,
        Self::Forbidden,
        Self::TooLarge,
        Self::Failed,
    ];

    /// Its tag, from 1: tag 0 is an answer.
    const fn tag(self) -> u8 {
        match self {
            Self::TimedOut => 1,
            Self::Forbidden => 2,
            Self::TooLarge => 3,
            Self::Failed => 4,
        }
    }

    fn of(tag: u8) -> Result<Self, DecodeError> {
        Self::ALL
            .get(usize::from(tag).wrapping_sub(1))
            .copied()
            .ok_or(DecodeError::Invalid)
    }
}

/// A handler's call, in parts: its app, procedure, prefixes and
/// arguments.
pub(crate) type Handing = (AppName, Vec<u8>, Vec<Vec<u8>>, Vec<Vec<u8>>);

/// What an outcall came to.
pub type Fetched = std::result::Result<Response, Unanswered>;

/// How an answer reaches its handler, as the arguments of its call.
trait Args {
    /// `context`, then `0 | status u16 BE`, the body, and each header's
    /// name and value in turn for an answer, or the tag of why there was
    /// none.
    fn args(&self, context: &[u8]) -> Vec<Vec<u8>>;
}

impl Args for Fetched {
    fn args(&self, context: &[u8]) -> Vec<Vec<u8>> {
        let mut args = vec![context.to_vec()];
        match self {
            Ok(response) => {
                let [high, low] = response.status.to_be_bytes();
                args.push(vec![ANSWERED, high, low]);
                args.push(response.body.clone());
                for (name, value) in &response.headers {
                    args.push(name.as_bytes().to_vec());
                    args.push(value.clone());
                }
            }
            Err(unanswered) => args.push(vec![unanswered.tag()]),
        }
        args
    }
}

/// The tag of an answer.
const ANSWERED: u8 = 0;

/// The answer to an outcall, as its shard's leader brings it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcalled {
    id: OutcallId,
    answer: Fetched,
}

impl Outcalled {
    /// `answer`, to the outcall `id`.
    #[must_use]
    pub const fn new(id: OutcallId, answer: Fetched) -> Self {
        Self { id, answer }
    }

    /// The outcall it answers.
    #[must_use]
    pub const fn id(&self) -> OutcallId {
        self.id
    }

    /// What a call that hands the answer to the handler `sent` names
    /// is: of `sent`'s app, of the handler, on the prefixes `sent`
    /// declares, with the answer's arguments.
    pub(crate) fn handing(&self, sent: Sent) -> Handing {
        let Sent { app, outcall } = sent;
        let args = self.answer.args(&outcall.context);
        (app, outcall.handler.into_vec(), outcall.prefixes, args)
    }

    /// Appends `id | 0 | status u16 | count u32 | (name | value)* | body`
    /// for an answer, or `id | tag u8` for why there was none.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.id.encode(out);
        match &self.answer {
            Ok(response) => {
                out.push(ANSWERED);
                out.extend_from_slice(&response.status.to_le_bytes());
                put_headers(out, &response.headers)?;
                put_bytes(out, &response.body).map_err(Error::too_large)
            }
            Err(unanswered) => {
                out.push(unanswered.tag());
                Ok(())
            }
        }
    }

    /// Reads what [`Outcalled::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = OutcallId::decode(reader)?;
        let answer = match reader.read::<u8>()? {
            ANSWERED => Ok(Response::new(
                reader.read()?,
                read_headers(reader)?,
                reader.bytes()?.to_vec(),
            )),
            tag => Err(Unanswered::of(tag)?),
        };
        Ok(Self { id, answer })
    }
}

/// An outcall in a shard's outbox, with the app that asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    app: AppName,
    outcall: Outcall,
}

impl Sent {
    /// `outcall`, which `app` asked for.
    pub(crate) const fn new(app: AppName, outcall: Outcall) -> Self {
        Self { app, outcall }
    }

    /// The app that asked for it.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The request.
    #[must_use]
    pub const fn outcall(&self) -> &Outcall {
        &self.outcall
    }

    /// What a call of its handler is, given nothing: its app, the
    /// handler and the prefixes it declares.
    pub(crate) fn handing(&self) -> Handing {
        (
            self.app.clone(),
            self.outcall.handler.to_vec(),
            self.outcall.prefixes.clone(),
            Vec::new(),
        )
    }

    /// Appends the app, then the outcall.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.app.encode(out)?;
        self.outcall.encode(out)
    }

    /// Reads what [`Sent::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(
            AppName::decode(reader)?,
            Outcall::decode(reader)?,
        ))
    }
}

/// Appends `count u32 | (name | value)*`.
fn put_headers(out: &mut Vec<u8>, headers: &[Header]) -> Result<()> {
    let count = u32::try_from(headers.len()).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&count.to_le_bytes());
    for (name, value) in headers {
        put_bytes(out, name.as_bytes()).map_err(Error::too_large)?;
        put_bytes(out, value).map_err(Error::too_large)?;
    }
    Ok(())
}

/// Reads what [`put_headers`] wrote off the front of `reader`.
fn read_headers(reader: &mut Reader<'_>) -> Result<Vec<Header>, DecodeError> {
    let mut headers = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        headers.push((text(reader.bytes()?)?, reader.bytes()?.to_vec()));
    }
    Ok(headers)
}

/// `bytes` as text.
fn text(bytes: &[u8]) -> Result<Box<str>, DecodeError> {
    std::str::from_utf8(bytes)
        .map(Into::into)
        .map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests;
