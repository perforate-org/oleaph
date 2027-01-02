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
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cohort::Person;
use oleaph_cow::Id;

pub(crate) mod addressee;
pub(crate) mod awaited;
pub(crate) mod cause;
pub(crate) mod daemon;
pub(crate) mod heard;
pub(crate) mod inbound;
pub(crate) mod journal;
pub(crate) mod mail;
pub(crate) mod message;
pub(crate) mod signed;

use self::addressee::Addressee;
use self::mail::{Mail, MailId};
use self::message::{Delivery, Message};
use crate::across::Deadline;
use crate::command::app::AppName;
use crate::command::install::DaemonName;
use crate::error::{Error, Result};
use crate::outcome::{Abort, Interpreted};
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
    /// `QUERY`: a request that only reads, like `GET`, but carries what it
    /// asks in its body (the IETF's HTTP QUERY method).
    Query,
}

impl Method {
    const ALL: [Self; 7] = [
        Self::Get,
        Self::Head,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Query,
    ];

    /// Its name in a request line.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Query => "QUERY",
        }
    }

    /// Whether a request by it changes nothing at the server.
    #[must_use]
    pub const fn only_reads(self) -> bool {
        matches!(self, Self::Get | Self::Head | Self::Query)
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
            Self::Query => 6,
        }
    }

    fn of(tag: u8) -> Result<Self, DecodeError> {
        Self::ALL
            .get(usize::from(tag))
            .copied()
            .ok_or(DecodeError::Invalid)
    }
}

/// Its name in a request line.
impl AsRef<str> for Method {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for Method {
    type Err = Unmethodical;

    /// The method a request line names, as [`Method`]'s `Display` writes
    /// it.
    fn from_str(name: &str) -> Result<Self, Unmethodical> {
        Self::ALL
            .into_iter()
            .find(|method| method.as_str() == name)
            .ok_or(Unmethodical)
    }
}

/// A method an app's HTTP requests do not use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no such method")]
#[non_exhaustive]
pub struct Unmethodical;

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A header's name and value.
pub type Header = (Box<str>, Vec<u8>);

/// An HTTP request an app asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    method: Method,
    url: Box<str>,
    headers: Vec<Header>,
    body: Vec<u8>,
    limit: u32,
}

impl Request {
    /// `method` to `url`, with no headers or body, whose answer may hold
    /// up to `limit` bytes.
    #[must_use]
    pub fn new(method: Method, url: &str, limit: u32) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
            limit,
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

    /// Whether whoever sent it takes `response`, whose body may be too long.
    pub(crate) fn takes(&self, response: &Response) -> bool {
        u32::try_from(response.body.len()).is_ok_and(|len| len <= self.limit)
    }

    /// Whom it is for.
    #[must_use]
    pub fn addressee(&self) -> Addressee {
        if self.of_model().is_some() {
            Addressee::Model
        } else {
            Addressee::Web
        }
    }

    /// The path that it asks a model for, if it does, with what follows.
    #[must_use]
    pub fn of_model(&self) -> Option<&str> {
        addressee::of_model(&self.url)
    }

    /// Whether it changes nothing, whoever it is for.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        self.method.only_reads() || self.addressee() == Addressee::Model
    }

    /// Appends `method u8 | url | count u32 | (name | value)* | body |
    /// limit u32`, the url, each name and value, and the body length
    /// prefixed.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.push(self.method.tag());
        put_bytes(out, self.url.as_bytes()).map_err(Error::too_large)?;
        put_headers(out, &self.headers)?;
        put_bytes(out, &self.body).map_err(Error::too_large)?;
        out.extend_from_slice(&self.limit.to_le_bytes());
        Ok(())
    }

    /// Reads what [`Request::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            method: Method::of(reader.read()?)?,
            url: text(reader.bytes()?)?,
            headers: read_headers(reader)?,
            body: reader.bytes()?.to_vec(),
            limit: reader.read()?,
        })
    }
}

/// Where an outcall goes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recipient {
    /// A server on the web, which the shard's leader sends an HTTP
    /// request.
    Web(Request),
    /// An app of the same space, whose procedure the shard's leader
    /// calls.
    App(Message),
    /// A daemon of the same space, whose program answers an HTTP request.
    Daemon(Mail),
    /// The app's own handler, once the shard's clock reaches this moment:
    /// a timer.
    Later(Deadline),
}

/// The tag of [`Recipient::Web`].
const TO_WEB: u8 = 0;
/// The tag of [`Recipient::App`].
const TO_APP: u8 = 1;
/// The tag of [`Recipient::Later`].
const TO_LATER: u8 = 2;

/// The tag of [`Recipient::Daemon`].
const TO_DAEMON: u8 = 3;

/// What an app asks to reach outside the call that asks, and the
/// procedure of the app that takes the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcall {
    to: Recipient,
    handler: Box<[u8]>,
    prefixes: Vec<Vec<u8>>,
    context: Vec<u8>,
}

impl Outcall {
    /// What reaches `to`, whose answer goes to the procedure `handler`,
    /// which declares no keys and is given no context.
    #[must_use]
    pub fn to(to: Recipient, handler: &[u8]) -> Self {
        Self {
            to,
            handler: handler.into(),
            prefixes: Vec::new(),
            context: Vec::new(),
        }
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

    /// Where it is to be sent by `now`: none yet for a timer whose
    /// moment the clock has not reached.
    #[must_use]
    pub fn sending(&self, now: Deadline) -> Option<Recipient> {
        match self.due() {
            Some(due) if now < due => None,
            _ => Some(self.to.clone()),
        }
    }

    /// The moment it is due at, if it is a timer: no answer to it applies
    /// before the shard's clock reaches it.
    #[must_use]
    pub const fn due(&self) -> Option<Deadline> {
        match &self.to {
            Recipient::Later(due) => Some(*due),
            Recipient::Web(_) | Recipient::App(_) | Recipient::Daemon(_) => None,
        }
    }

    /// The request, if it goes to the web.
    pub(crate) const fn request(&self) -> Option<&Request> {
        match &self.to {
            Recipient::Web(request) => Some(request),
            Recipient::App(_) | Recipient::Daemon(_) | Recipient::Later(_) => None,
        }
    }

    /// The message, if it is one to an app.
    const fn message(&self) -> Option<&Message> {
        match &self.to {
            Recipient::App(message) => Some(message),
            Recipient::Web(_) | Recipient::Daemon(_) | Recipient::Later(_) => None,
        }
    }

    /// How it is delivered and its call's parts, as
    /// [`Message::delivering`] says, if it is a message to an app.
    fn delivering(&self) -> Option<(Delivery, Handing)> {
        self.message()?.delivering()
    }

    /// The mail, if it goes to a daemon.
    #[must_use]
    pub const fn mail(&self) -> Option<&Mail> {
        match &self.to {
            Recipient::Daemon(mail) => Some(mail),
            Recipient::Web(_) | Recipient::App(_) | Recipient::Later(_) => None,
        }
    }

    /// Whether a procedure is to be told what came of it: none is when the
    /// handler has no name.
    #[must_use]
    pub const fn is_followed(&self) -> bool {
        !self.handler.is_empty()
    }

    /// The call of its handler, of `app`, given what `args` makes of its
    /// context.
    fn handed(&self, app: AppName, args: impl FnOnce(&[u8]) -> Vec<Vec<u8>>) -> Handing {
        let args = args(&self.context);
        (app, self.handler.to_vec(), self.prefixes.clone(), args)
    }

    /// It as a shard keeps it once a call `asked` for it, whose first key it
    /// says, at a place and on a clock: a message [stamped](Message), a mail
    /// numbered after the `last` one to its daemon, which it is from then
    /// on.
    fn stamped<'l>(
        self,
        asked: (&[u8], (Version, u32), Deadline),
        last: impl FnOnce(&DaemonName) -> &'l mut Option<MailId>,
    ) -> Self {
        let to = match self.to {
            Recipient::App(message) => {
                let (home, at, now) = asked;
                Recipient::App(message.stamped(home, at, now))
            }
            Recipient::Daemon(mail) => Recipient::Daemon(mail.numbered(asked, last)),
            to @ (Recipient::Web(_) | Recipient::Later(_)) => to,
        };
        Self { to, ..self }
    }

    /// It with nothing of what a mail asks but how much it takes.
    fn emptied(self) -> Self {
        let to = match self.to {
            Recipient::Daemon(mail) => Recipient::Daemon(mail.emptied()),
            to @ (Recipient::Web(_) | Recipient::App(_) | Recipient::Later(_)) => to,
        };
        Self { to, ..self }
    }

    /// Appends `0 | request`, `1 | message`, `2 | due u64` or `3 | mail`, then
    /// `handler | count u32 | prefix* | context`, each handler, prefix and
    /// context length prefixed.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match &self.to {
            Recipient::Web(request) => {
                out.push(TO_WEB);
                request.encode(out)?;
            }
            Recipient::App(message) => {
                out.push(TO_APP);
                message.encode(out)?;
            }
            Recipient::Later(due) => {
                out.push(TO_LATER);
                due.encode(out);
            }
            Recipient::Daemon(mail) => {
                out.push(TO_DAEMON);
                mail.encode(out)?;
            }
        }
        put_bytes(out, &self.handler).map_err(Error::too_large)?;
        put_each(out, &self.prefixes)?;
        put_bytes(out, &self.context).map_err(Error::too_large)
    }

    /// Reads what [`Outcall::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let to = match reader.read::<u8>()? {
            TO_WEB => Recipient::Web(Request::decode(reader)?),
            TO_APP => Recipient::App(Message::decode(reader)?),
            TO_LATER => Recipient::Later(Deadline::decode(reader)?),
            TO_DAEMON => Recipient::Daemon(Mail::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let handler = reader.bytes()?.into();
        let prefixes = read_each(reader)?;
        let context = reader.bytes()?.to_vec();
        Ok(Self {
            to,
            handler,
            prefixes,
            context,
        })
    }
}

/// Appends `count u32 | bytes*`, each length prefixed.
fn put_each(out: &mut Vec<u8>, list: &[Vec<u8>]) -> Result<()> {
    let count = u32::try_from(list.len()).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&count.to_le_bytes());
    list.iter()
        .try_for_each(|bytes| put_bytes(out, bytes).map_err(Error::too_large))
}

/// Reads what [`put_each`] wrote off the front of `reader`.
fn read_each(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| Ok(reader.bytes()?.to_vec())).collect()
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

impl Id for OutcallId {
    fn key(&self) -> impl AsRef<[u8]> {
        <[u8; Self::LEN]>::from(*self)
    }

    fn of(key: &[u8]) -> Option<Self> {
        <[u8; Self::LEN]>::try_from(key).ok().map(Self::from)
    }
}

/// Its bytes, in whose order outcalls were asked for: `at u64 | index u32`,
/// big endian.
impl From<OutcallId> for [u8; OutcallId::LEN] {
    fn from(id: OutcallId) -> Self {
        let mut bytes = [0; OutcallId::LEN];
        let (at, index) = bytes.split_at_mut(8);
        at.copy_from_slice(&id.at.get().to_be_bytes());
        index.copy_from_slice(&id.index.to_be_bytes());
        bytes
    }
}

impl From<[u8; Self::LEN]> for OutcallId {
    fn from(bytes: [u8; Self::LEN]) -> Self {
        let (mut at, mut index) = ([0; 8], [0; 4]);
        let (front, back) = bytes.split_at(8);
        at.copy_from_slice(front);
        index.copy_from_slice(back);
        Self::new(
            Version::new(u64::from_be_bytes(at)),
            u32::from_be_bytes(index),
        )
    }
}

impl OutcallId {
    /// How many bytes it takes.
    pub(crate) const LEN: usize = 12;

    /// The `index`th request of the call applied at `at`.
    #[must_use]
    pub const fn new(at: Version, index: u32) -> Self {
        Self { at, index }
    }

    /// The version of the call that asked for it, and which of the
    /// outcalls of that call it is, from 0.
    #[must_use]
    pub const fn parts(self) -> (Version, u32) {
        (self.at, self.index)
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

    /// Whether it answers what was asked, and is no error of the server: one
    /// has a status of 500 or more.
    #[must_use]
    pub const fn is_answer(&self) -> bool {
        self.status < 500
    }

    /// Its headers, to change.
    const fn headers_mut(&mut self) -> &mut Vec<Header> {
        &mut self.headers
    }

    /// Its status code, headers and body.
    #[must_use]
    pub fn into_parts(self) -> (u16, Vec<Header>, Vec<u8>) {
        (self.status, self.headers, self.body)
    }

    /// Appends `status u16 | count u32 | (name | value)* | body`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.status.to_le_bytes());
        put_headers(out, &self.headers)?;
        put_bytes(out, &self.body).map_err(Error::too_large)
    }

    /// Reads what [`Response::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(
            reader.read()?,
            read_headers(reader)?,
            reader.bytes()?.to_vec(),
        ))
    }
}

/// What a handler replies: the response, as `Response::try_from` reads
/// it back.
impl TryFrom<&Response> for Vec<u8> {
    type Error = Error;

    /// # Errors
    ///
    /// When a part is too long to encode.
    fn try_from(response: &Response) -> Result<Self> {
        let mut out = Self::new();
        response.encode(&mut out)?;
        Ok(out)
    }
}

/// The response a handler replied, as `Vec::try_from` wrote it.
impl TryFrom<&[u8]> for Response {
    type Error = DecodeError;

    /// # Errors
    ///
    /// When `bytes` holds anything else.
    fn try_from(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let response = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(response)
    }
}

/// Why an outcall brought back no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unanswered {
    /// The server did not answer in time.
    TimedOut,
    /// The space does not let its apps call this place.
    Forbidden,
    /// The answer's body held more than the request's limit.
    TooLarge,
    /// The request could not be sent, or its answer read.
    Failed,
    /// The app called would not take the message: it is not installed,
    /// or the keys the message declares are not its to touch.
    Refused,
    /// The message was not delivered before its moment passed: it never
    /// ran, and never will.
    Expired,
    /// The shard of the app called no longer remembers whether it took
    /// the message, as every answer to its deliveries was lost until long
    /// after its moment: it ran once, or never, and never will now.
    Unknown,
    /// The members of a BFT shard's committee each sent the request, and
    /// too few of them were answered alike.
    Disagreed,
    /// The daemon asked tried as often as it may, and its program never
    /// answered: it may have done a part of the work.
    GivenUp,
}

impl Unanswered {
    const ALL: [Self; 9] = [
        Self::TimedOut,
        Self::Forbidden,
        Self::TooLarge,
        Self::Failed,
        Self::Refused,
        Self::Expired,
        Self::Unknown,
        Self::Disagreed,
        Self::GivenUp,
    ];

    /// Why a message whose delivery was aborted for `abort` is never
    /// delivered: it came too late, or so late that the receiving shard
    /// forgot whether it took it, or the app is not installed or its keys
    /// are not its to touch. `None` when it is to be delivered again.
    #[must_use]
    pub const fn of_delivery(abort: &Abort) -> Option<Self> {
        if matches!(abort, Abort::Expired) {
            Some(Self::Expired)
        } else if matches!(abort, Abort::Unrecalled) {
            Some(Self::Unknown)
        } else if matches!(
            abort,
            Abort::Uninstalled
                | Abort::Ungranted
                | Abort::Ungraphed
                | Abort::Undeclared(_)
                | Abort::Guarded
                | Abort::Unscripted
        ) {
            Some(Self::Refused)
        } else {
            None
        }
    }

    /// Its tag, from 1: tag 0 is an answer, and 7 to 9 are what came
    /// back otherwise.
    const fn tag(self) -> u8 {
        match self {
            Self::TimedOut => 1,
            Self::Forbidden => 2,
            Self::TooLarge => 3,
            Self::Failed => 4,
            Self::Refused => 5,
            Self::Expired => 6,
            Self::Unknown => 10,
            Self::Disagreed => 11,
            Self::GivenUp => 12,
        }
    }

    fn of(tag: u8) -> Result<Self, DecodeError> {
        Self::ALL
            .into_iter()
            .find(|unanswered| unanswered.tag() == tag)
            .ok_or(DecodeError::Invalid)
    }
}

/// A handler's call, in parts: its app, procedure, prefixes and
/// arguments.
pub(crate) type Handing = (AppName, Vec<u8>, Vec<Vec<u8>>, Vec<Vec<u8>>);

/// What an HTTP request came to.
pub type Fetched = std::result::Result<Response, Unanswered>;

/// What a message came to: what the procedure it called replied.
pub type Replied = std::result::Result<Interpreted, Unanswered>;

/// What came back to an outcall: a server's answer, or a procedure's
/// reply.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Returned {
    Response(Response),
    Reply(Interpreted),
    Fired,
}

/// How an answer reaches its handler, as the arguments of its call.
trait Args {
    /// `context`, then `0 | status u16 BE`, the body, and each header's
    /// name and value in turn for an answer, or the tag of why there was
    /// none.
    fn args(&self, context: &[u8]) -> Vec<Vec<u8>>;
}

impl Args for std::result::Result<Returned, Unanswered> {
    fn args(&self, context: &[u8]) -> Vec<Vec<u8>> {
        let mut args = vec![context.to_vec()];
        match self {
            Ok(Returned::Reply(Interpreted::Replied(reply))) => {
                args.push(vec![REPLIED]);
                args.push(reply.clone());
            }
            Ok(Returned::Reply(Interpreted::Failed(reply))) => {
                args.push(vec![FAILED]);
                args.push(reply.clone());
            }
            Ok(Returned::Fired) => args.push(vec![FIRED]),
            Ok(Returned::Response(response)) => {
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
/// The tag of a reply of a procedure that ended well.
const REPLIED: u8 = 7;
/// The tag of a reply of a procedure that failed.
const FAILED: u8 = 8;
/// The tag of a timer that came due.
const FIRED: u8 = 9;

/// Appends the tag of an answer and the answer, or the tag of why there was
/// none.
fn put_fetched(out: &mut Vec<u8>, came: std::result::Result<&Response, Unanswered>) -> Result<()> {
    match came {
        Ok(response) => {
            out.push(ANSWERED);
            response.encode(out)
        }
        Err(unanswered) => {
            out.push(unanswered.tag());
            Ok(())
        }
    }
}

/// Reads the rest of what [`put_fetched`] wrote, once its `tag` was read.
fn read_fetched(tag: u8, reader: &mut Reader<'_>) -> std::result::Result<Fetched, DecodeError> {
    Ok(match tag {
        ANSWERED => Ok(Response::decode(reader)?),
        tag => Err(Unanswered::of(tag)?),
    })
}

/// The answer to an outcall, as its shard's leader brings it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcalled {
    id: OutcallId,
    answer: std::result::Result<Returned, Unanswered>,
}

impl Outcalled {
    /// `answer`, to the HTTP request `id`.
    #[must_use]
    pub fn new(id: OutcallId, answer: Fetched) -> Self {
        Self {
            id,
            answer: answer.map(Returned::Response),
        }
    }

    /// That the timer `id` came due.
    #[must_use]
    pub const fn fired(id: OutcallId) -> Self {
        Self {
            id,
            answer: Ok(Returned::Fired),
        }
    }

    /// `reply`, to the message `id`.
    #[must_use]
    pub fn replied(id: OutcallId, reply: Replied) -> Self {
        Self {
            id,
            answer: reply.map(Returned::Reply),
        }
    }

    /// The outcall it answers.
    #[must_use]
    pub const fn id(&self) -> OutcallId {
        self.id
    }

    /// What an HTTP request came to, if it answers one.
    fn into_fetched(self) -> Option<Fetched> {
        match self.answer {
            Ok(Returned::Response(response)) => Some(Ok(response)),
            Ok(Returned::Reply(_) | Returned::Fired) => None,
            Err(unanswered) => Some(Err(unanswered)),
        }
    }

    /// What a call of the handler that `sent` names is: of the app that sent it,
    /// on the prefixes it declares, with the arguments of the `answer`, or with
    /// none.
    pub(crate) fn handing(answer: Option<&Self>, sent: &Sent) -> Handing {
        let Sent { app, outcall, .. } = sent;
        outcall.handed(app.clone(), |context| {
            answer.map_or_else(Vec::new, |outcalled| outcalled.answer.args(context))
        })
    }

    /// Appends `id | 0 | status u16 | count u32 | (name | value)* | body`
    /// for an answer, `id | 7 | reply` or `id | 8 | reply` for a reply
    /// of a procedure that ended well or failed, or `id | tag u8` for why
    /// there was none.
    ///
    /// # Errors
    ///
    /// When a part is longer than its prefix counts.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(self.id.key().as_ref());
        match &self.answer {
            Ok(Returned::Reply(Interpreted::Replied(reply))) => {
                out.push(REPLIED);
                put_bytes(out, reply).map_err(Error::too_large)
            }
            Ok(Returned::Reply(Interpreted::Failed(reply))) => {
                out.push(FAILED);
                put_bytes(out, reply).map_err(Error::too_large)
            }
            Ok(Returned::Fired) => {
                out.push(FIRED);
                Ok(())
            }
            Ok(Returned::Response(response)) => put_fetched(out, Ok(response)),
            Err(unanswered) => put_fetched(out, Err(*unanswered)),
        }
    }

    /// Reads what [`Outcalled::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are no answer.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = OutcallId::from(reader.read::<[u8; OutcallId::LEN]>()?);
        let answer = match reader.read::<u8>()? {
            REPLIED => Ok(Returned::Reply(Interpreted::Replied(
                reader.bytes()?.to_vec(),
            ))),
            FAILED => Ok(Returned::Reply(Interpreted::Failed(
                reader.bytes()?.to_vec(),
            ))),
            FIRED => Ok(Returned::Fired),
            tag => read_fetched(tag, reader)?.map(Returned::Response),
        };
        Ok(Self { id, answer })
    }
}

/// An outcall in a shard's outbox, with the app that asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    app: AppName,
    outcall: Outcall,
    /// Whom the call that asked for it was of: so is the one that takes its
    /// answer.
    person: Option<Person>,
}

impl Sent {
    /// `outcall`, which `app` asked for.
    #[must_use]
    pub const fn new(app: AppName, outcall: Outcall) -> Self {
        Self {
            app,
            outcall,
            person: None,
        }
    }

    /// It, asked for by a call of `person`.
    pub(crate) fn of_person(self, person: Person) -> Self {
        Self {
            person: Some(person),
            ..self
        }
    }

    /// Whom the call that asked for it was of, if that is known.
    pub(crate) const fn person(&self) -> Option<Person> {
        self.person
    }

    /// It stamped as [`Outcall::stamped`] does.
    pub(crate) fn stamped<'l>(
        self,
        asked: (&[u8], (Version, u32), Deadline),
        last: impl FnOnce(&DaemonName) -> &'l mut Option<MailId>,
    ) -> Self {
        Self {
            outcall: self.outcall.stamped(asked, last),
            ..self
        }
    }

    /// It without what a mail asks, which is kept elsewhere: what is to be told
    /// of its answer.
    pub(crate) fn emptied(self) -> Self {
        Self {
            outcall: self.outcall.emptied(),
            ..self
        }
    }

    /// The request.
    #[must_use]
    pub const fn outcall(&self) -> &Outcall {
        &self.outcall
    }

    /// How it is delivered and its call's parts, if it is a message to an
    /// app that a shard keeps.
    pub(crate) fn delivering(&self) -> Option<(Delivery, Handing)> {
        self.outcall.delivering()
    }

    /// The parts of the call that it is a message for, if it is one to an app.
    pub(crate) fn message(&self) -> Option<Handing> {
        self.outcall.message().map(Message::parts)
    }

    /// Appends the app, whom it is of as [`Person::put`] does, then the
    /// outcall.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.app.encode(out)?;
        Person::put(self.person, out);
        self.outcall.encode(out)
    }

    /// Reads what [`Sent::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            app: AppName::decode(reader)?,
            person: Person::read(reader)?,
            outcall: Outcall::decode(reader)?,
        })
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
