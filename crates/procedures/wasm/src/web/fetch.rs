//! The HTTP requests that a handler sends and awaits itself, and the moments
//! that it waits for.
//!
//! None is sent from here. A request whose answer the call carries is
//! answered with that; any other is never answered, and once the handler can
//! do nothing but wait, the call stops and says which ones it wants.
//!
//! Nobody waits for a moment either. The handler's clock stands still while it
//! has anything to do, and then moves on to what comes first: an answer, at
//! the moment that it came at, or a moment that the handler waits for.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes};
use oleaph_storage::{Answers, Asking, Fetched, Method, Request, Unanswered, Wanted};
use wasmtime::StoreContextMut;
use wasmtime::component::Resource;
use wasmtime_wasi::p2::{DynPollable, Pollable, subscribe as pollable_of};
use wasmtime_wasi_http::p2::bindings::http::types::{
    self, ErrorCode, HostFutureIncomingResponse as _,
};
use wasmtime_wasi_http::p2::body::HyperOutgoingBody;
use wasmtime_wasi_http::p2::types::{
    HostFutureIncomingResponse, HostIncomingResponse, HostOutgoingRequest,
};
use wasmtime_wasi_http::{RequestOptions, WasiHttpView as _};

use super::Visitor;

/// The most bytes an answer's body may hold.
const MOST_ANSWERED: u32 = 2 << 20;
/// The most bytes a request's body may hold.
const MOST_SENT: usize = 2 << 20;

/// What a handler sent, and what the call carries of the answers.
#[derive(Clone)]
pub(crate) struct Fetching(Arc<Mutex<Inner>>);

struct Inner {
    /// In the order that their bodies ended in.
    asking: Asking,
    clock: Arc<AtomicU64>,
    /// The moments to come that the handler waits for.
    moments: BTreeSet<u64>,
    /// How many requests the handler sent.
    count: usize,
    /// By the number of the future that the handler has of each.
    sent: BTreeMap<u32, Sent>,
    waiting: Vec<Waker>,
}

enum Sent {
    /// The handler may still be writing its body.
    Writing(Writing),
    /// It awaits an answer that the call does not carry.
    Awaiting,
    Answered(u64, Fetched),
}

/// A request whose body a handler writes.
struct Writing {
    request: Request,
    body: Option<HyperOutgoingBody>,
    read: Vec<u8>,
}

/// How far a handler is with the body of a request.
enum Written {
    /// It has more to write, and wrote nothing since.
    Waits(Writing),
    /// It wrote something, and may write more.
    Wrote(Writing),
    All(Request),
    TooMuch,
}

impl Writing {
    /// Reads what the handler wrote since.
    fn read_on(mut self, context: &mut Context<'_>) -> Written {
        let before = self.read.len();
        while let Some(body) = &mut self.body {
            match Pin::new(body).poll_frame(context) {
                Poll::Ready(Some(Ok(frame))) => {
                    let data = frame.into_data().unwrap_or_default();
                    self.read.extend_from_slice(&data);
                }
                Poll::Ready(Some(Err(_)) | None) => self.body = None,
                Poll::Pending if self.read.len() == before => return Written::Waits(self),
                Poll::Pending => return Written::Wrote(self),
            }
            if self.read.len() > MOST_SENT {
                return Written::TooMuch;
            }
        }
        Written::All(self.request.with_body(self.read))
    }
}

impl Inner {
    /// What `request` awaits, whose body is there.
    fn ask(&mut self, request: Request) -> Sent {
        match self.asking.ask(request) {
            Ok(Some((at, fetched))) => Sent::Answered(at.nanos(), fetched),
            Ok(None) => Sent::Awaiting,
            Err(_) => Sent::Answered(0, Err(Unanswered::TooLarge)),
        }
    }

    /// See [`Fetching::moves`].
    fn moves(&mut self, context: &mut Context<'_>) -> bool {
        let mut moved = false;
        for (number, sent) in std::mem::take(&mut self.sent) {
            let sent = match sent {
                Sent::Writing(writing) => {
                    let written = writing.read_on(context);
                    moved |= !matches!(written, Written::Waits(_));
                    match written {
                        Written::Waits(more) | Written::Wrote(more) => Sent::Writing(more),
                        Written::All(request) => self.ask(request),
                        Written::TooMuch => Sent::Answered(0, Err(Unanswered::TooLarge)),
                    }
                }
                Sent::Awaiting | Sent::Answered(..) => sent,
            };
            let _none = self.sent.insert(number, sent);
        }
        if moved {
            self.waiting.drain(..).for_each(Waker::wake);
        }
        moved
    }

    /// What the handler's clock reads, in nanoseconds since the Unix epoch.
    fn now(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }

    /// Whether the request of this `number` has its answer by now. If not,
    /// `context` is woken once anything moved.
    fn answered(&mut self, number: u32, context: &Context<'_>) -> Poll<()> {
        let there = match self.sent.get(&number) {
            Some(Sent::Writing(..) | Sent::Awaiting) => Poll::Pending,
            Some(Sent::Answered(at, _)) => self.by_now(*at),
            None => Poll::Ready(()),
        };
        self.told(there, context)
    }

    /// Whether `moment` came. If not, `context` is woken once anything moved.
    fn came(&mut self, moment: Option<u64>, context: &Context<'_>) -> Poll<()> {
        let came = moment.map_or(Poll::Pending, |moment| self.by_now(moment));
        if came.is_pending() {
            self.moments.extend(moment);
        }
        self.told(came, context)
    }

    /// Ready if the handler's clock reads `moment`, or later.
    fn by_now(&self, moment: u64) -> Poll<()> {
        if moment <= self.now() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    /// `there`, whose `context` is woken once anything moved if it waits.
    fn told(&mut self, there: Poll<()>, context: &Context<'_>) -> Poll<()> {
        if there.is_pending() {
            self.waiting.push(context.waker().clone());
        }
        there
    }

    /// When the first answer came that the handler has not heard of yet.
    fn next_answer(&self) -> Option<u64> {
        let now = self.now();
        let came = self.sent.values().filter_map(|sent| match sent {
            Sent::Answered(at, _) if *at > now => Some(*at),
            Sent::Answered(..) | Sent::Writing(_) | Sent::Awaiting => None,
        });
        came.min()
    }

    /// See [`Fetching::passes`].
    fn passes(&mut self) -> Result<(), Option<Wanted>> {
        let answer = self.next_answer();
        // What happens before an answer that is yet to be asked for is not known.
        if answer.is_none()
            && let Some(wanted) = self.asking.wanted()
        {
            return Err(Some(wanted));
        }
        let moment = self.moments.first().copied();
        let next = answer.into_iter().chain(moment).min().ok_or(None)?;
        let _before = self.clock.fetch_max(next, Ordering::Relaxed);
        // Whoever still waits for a moment says so again.
        self.moments.clear();
        self.waiting.drain(..).for_each(Waker::wake);
        Ok(())
    }
}

impl Fetching {
    pub(super) fn new(answers: Option<Answers>, clock: Arc<AtomicU64>) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            asking: Asking::new(answers),
            clock,
            moments: BTreeSet::new(),
            count: 0,
            sent: BTreeMap::new(),
            waiting: Vec::new(),
        })))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads on what the handler writes as the bodies of its requests:
    /// whether there was anything.
    pub(crate) fn moves(&self, context: &mut Context<'_>) -> bool {
        self.inner().moves(context)
    }

    /// Moves the clock of a handler that can do nothing but wait to what comes
    /// first: an answer, or a moment that it waits for.
    ///
    /// # Errors
    ///
    /// The requests whose answers the call does not carry, where one of them
    /// may come first, and `None` where the handler waits for nothing that comes.
    pub(crate) fn passes(&self) -> Result<(), Option<Wanted>> {
        self.inner().passes()
    }

    /// What becomes ready `nanos` from now.
    pub(super) fn after(self, nanos: u64) -> Moment {
        let moment = self.inner().now().checked_add(nanos);
        Moment(self, moment)
    }
}

/// Waits until a moment comes, which none past the last one does.
pub(super) struct Moment(Fetching, Option<u64>);

#[wasmtime_wasi::async_trait]
impl Pollable for Moment {
    async fn ready(&mut self) {
        std::future::poll_fn(|context| self.0.inner().came(self.1, context)).await;
    }
}

/// Waits until the answer of a request is there.
struct Awaited(Fetching, u32);

#[wasmtime_wasi::async_trait]
impl Pollable for Awaited {
    async fn ready(&mut self) {
        std::future::poll_fn(|context| self.0.inner().answered(self.1, context)).await;
    }
}

/// Takes the request that a handler sends.
pub(super) fn handle(
    mut store: StoreContextMut<'_, Visitor>,
    (request, options): (
        Resource<HostOutgoingRequest>,
        Option<Resource<RequestOptions>>,
    ),
) -> wasmtime::Result<(Result<Resource<HostFutureIncomingResponse>, ErrorCode>,)> {
    let visitor = store.data_mut();
    let request = visitor.table.delete(request)?;
    if let Some(options) = options {
        let _options = visitor.table.delete(options)?;
    }
    let writing = match asked(request) {
        Ok(writing) => writing,
        Err(code) => return Ok((Err(code),)),
    };
    let mut inner = visitor.fetching.inner();
    if inner.count >= Wanted::MOST {
        return Ok((Err(ErrorCode::ConnectionLimitReached),));
    }
    inner.count = inner.count.saturating_add(1);
    let future = visitor.table.push(HostFutureIncomingResponse::Consumed)?;
    let _none = inner.sent.insert(future.rep(), Sent::Writing(writing));
    drop(inner);
    Ok((Ok(future),))
}

/// `request` as a shard keeps one, and the body that the handler writes.
fn asked(request: HostOutgoingRequest) -> Result<Writing, ErrorCode> {
    let method = match request.method {
        types::Method::Get => Method::Get,
        types::Method::Head => Method::Head,
        types::Method::Post => Method::Post,
        types::Method::Put => Method::Put,
        types::Method::Patch => Method::Patch,
        types::Method::Delete => Method::Delete,
        types::Method::Other(name) if name == "QUERY" => Method::Query,
        types::Method::Connect
        | types::Method::Options
        | types::Method::Trace
        | types::Method::Other(_) => return Err(ErrorCode::HttpRequestMethodInvalid),
    };
    let scheme = match request.scheme {
        Some(types::Scheme::Http) => "http",
        Some(types::Scheme::Https) | None => "https",
        Some(types::Scheme::Other(_)) => return Err(ErrorCode::HttpProtocolError),
    };
    let authority = request.authority.unwrap_or_default();
    let path = request.path_with_query.unwrap_or_default();
    let url = format!("{scheme}://{authority}{path}");
    let mut headers: Vec<(Box<str>, Vec<u8>)> = request
        .headers
        .iter()
        .filter(|(name, _)| *name != "host" && *name != "content-length")
        .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()))
        .collect();
    headers.sort();
    let asked = Request::new(method, &url, MOST_ANSWERED).with_headers(headers);
    Ok(Writing {
        request: asked,
        body: request.body,
        read: Vec::new(),
    })
}

/// What becomes ready once the answer of a request is there.
pub(super) fn subscribe(
    mut store: StoreContextMut<'_, Visitor>,
    (future,): (Resource<HostFutureIncomingResponse>,),
) -> wasmtime::Result<(Resource<DynPollable>,)> {
    let visitor = store.data_mut();
    let awaited = Awaited(visitor.fetching.clone(), future.rep());
    let awaited = visitor.table.push(awaited)?;
    Ok((pollable_of(&mut visitor.table, awaited)?,))
}

type Got = Option<Result<Result<Resource<HostIncomingResponse>, ErrorCode>, ()>>;

/// The answer of a request, once it is there.
pub(super) fn get(
    mut store: StoreContextMut<'_, Visitor>,
    (future,): (Resource<HostFutureIncomingResponse>,),
) -> wasmtime::Result<(Got,)> {
    let visitor = store.data_mut();
    let mut inner = visitor.fetching.inner();
    if let Some(Sent::Writing(..) | Sent::Awaiting) = inner.sent.get(&future.rep()) {
        return Ok((None,));
    }
    let answered = inner.sent.remove(&future.rep());
    if let Some(Sent::Answered(at, _)) = &answered {
        let _before = inner.clock.fetch_max(*at, Ordering::Relaxed);
    }
    drop(inner);
    if let Some(Sent::Answered(_, fetched)) = answered {
        let kept = match fetched {
            Ok(kept) => kept,
            Err(why) => return Ok((Some(Ok(Err(code(why)))),)),
        };
        let (status, headers, body) = kept.into_parts();
        let mut built = http::Response::builder().status(status);
        for (name, value) in headers {
            built = built.header(name.as_ref(), value);
        }
        let body = Full::new(Bytes::from(body))
            .map_err(|never| match never {})
            .boxed_unsync();
        let Ok(response) = built.body(body) else {
            return Ok((Some(Ok(Err(ErrorCode::HttpProtocolError))),));
        };
        let worker = wasmtime_wasi::runtime::spawn(async {});
        *visitor.table.get_mut(&future)? =
            HostFutureIncomingResponse::Ready(Ok((response, worker)));
    }
    Ok((visitor.http().get(future)?,))
}

/// What a handler is told when nothing came back.
const fn code(why: Unanswered) -> ErrorCode {
    match why {
        Unanswered::Forbidden => ErrorCode::HttpRequestDenied,
        Unanswered::TimedOut => ErrorCode::ConnectionTimeout,
        Unanswered::TooLarge => ErrorCode::HttpResponseBodySize(None),
        Unanswered::Failed | _ => ErrorCode::DestinationUnavailable,
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Waker};

    use futures_util::StreamExt as _;
    use futures_util::stream::{iter, pending};
    use http_body_util::{BodyExt as _, StreamBody};
    use hyper::body::{Bytes, Frame};
    use oleaph_storage::Method;
    use wasmtime_wasi_http::FieldMap;
    use wasmtime_wasi_http::p2::bindings::http::types;
    use wasmtime_wasi_http::p2::types::HostOutgoingRequest;

    use super::{Written, asked};

    fn sends(method: types::Method, names: &[&'static str]) -> HostOutgoingRequest {
        let mut headers = FieldMap::new_mutable(1 << 10);
        for name in names {
            let name = http::HeaderName::from_static(name);
            let value = http::HeaderValue::from_static("x");
            let _before = headers.append_raw(name, value).unwrap();
        }
        HostOutgoingRequest {
            method,
            scheme: Some(types::Scheme::Http),
            authority: Some("till".to_owned()),
            path_with_query: Some("/pay?a".to_owned()),
            headers,
            body: None,
        }
    }

    #[test]
    fn a_request_goes_by_the_methods_that_a_shard_knows() {
        let other = |name: &str| types::Method::Other(name.to_owned());
        let Ok(writing) = asked(sends(other("QUERY"), &[])) else {
            panic!("it is known");
        };
        assert_eq!(writing.request.method(), Method::Query);
        assert_eq!(writing.request.url(), "http://till/pay?a");
        for method in [other("PURGE"), types::Method::Options] {
            assert!(asked(sends(method, &[])).is_err());
        }
    }

    #[test]
    fn whoever_sends_a_request_says_where_to_and_how_long_it_is() {
        let names = ["content-length", "x-b", "host", "x-a"];
        let Ok(writing) = asked(sends(types::Method::Get, &names)) else {
            panic!("it is known");
        };
        let headers = writing.request.headers().iter();
        let kept: Vec<_> = headers.map(|(name, _)| name.as_ref()).collect();
        assert_eq!(kept, ["x-a", "x-b"]);
    }

    #[test]
    fn one_who_writes_a_body_is_waited_for_only_after_it_wrote_something() {
        let part = Ok(Frame::data(Bytes::from_static(b"part")));
        let body = StreamBody::new(iter([part]).chain(pending()));
        let mut request = sends(types::Method::Post, &[]);
        request.body = Some(body.boxed_unsync());
        let Ok(writing) = asked(request) else {
            panic!("it is known");
        };
        let mut context = Context::from_waker(Waker::noop());
        let Written::Wrote(more) = writing.read_on(&mut context) else {
            panic!("it wrote a part");
        };
        let Written::Waits(more) = more.read_on(&mut context) else {
            panic!("it wrote no more");
        };
        assert_eq!(more.read, b"part");
    }
}
