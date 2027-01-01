//! The HTTP requests that a handler sends and awaits itself.
//!
//! None is sent from here. A request whose answer the call carries is
//! answered with that; any other is never answered, and once the handler can
//! do nothing but wait, the call stops and says which ones it wants.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes};
use oleaph_storage::{Fetched, Heard, Method, Request, Unanswered, Want, Wanted};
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
pub(super) struct Fetching(Arc<Mutex<Inner>>);

struct Inner {
    heard: Option<Heard>,
    clock: Arc<AtomicU64>,
    /// By the number of the future that the handler has of each.
    sent: BTreeMap<u32, Sent>,
    /// In the order that their bodies ended in.
    wanted: Vec<(Want, Request)>,
    /// How often each request was asked for.
    times: BTreeMap<Want, u32>,
    waiting: Vec<Waker>,
}

enum Sent {
    /// The handler may still be writing its body.
    Writing(Request, Option<HyperOutgoingBody>, Vec<u8>),
    /// It awaits an answer that the call does not carry.
    Awaiting,
    Answered(u64, Fetched),
}

impl Fetching {
    pub(super) fn new(heard: Option<Heard>, clock: Arc<AtomicU64>) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            heard,
            clock,
            sent: BTreeMap::new(),
            wanted: Vec::new(),
            times: BTreeMap::new(),
            waiting: Vec::new(),
        })))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads on what the handler writes as the bodies of its requests:
    /// whether there was anything.
    pub(super) fn moves(&self, context: &mut Context<'_>) -> bool {
        let mut inner = self.inner();
        let inner = &mut *inner;
        let mut moved = false;
        for sent in inner.sent.values_mut() {
            let Sent::Writing(request, body, read) = sent else {
                continue;
            };
            let ended = loop {
                let Some(writing) = body else { break true };
                match Pin::new(writing).poll_frame(context) {
                    Poll::Ready(Some(Ok(frame))) => {
                        moved = true;
                        if let Ok(data) = frame.into_data() {
                            read.extend_from_slice(&data);
                        }
                        if read.len() > MOST_SENT {
                            break true;
                        }
                    }
                    Poll::Ready(Some(Err(_)) | None) => break true,
                    Poll::Pending => break false,
                }
            };
            if !ended {
                continue;
            }
            moved = true;
            if read.len() > MOST_SENT {
                *sent = Sent::Answered(0, Err(Unanswered::TooLarge));
                continue;
            }
            let request = request.clone().with_body(std::mem::take(read));
            let Ok(first) = Want::of(&request, 0) else {
                *sent = Sent::Answered(0, Err(Unanswered::TooLarge));
                continue;
            };
            let times = inner.times.entry(first).or_default();
            let want = Want::of(&request, *times).unwrap_or(first);
            *times = times.saturating_add(1);
            let answer = inner.heard.as_ref().and_then(|heard| heard.answer(want));
            *sent = if let Some((at, fetched)) = answer {
                Sent::Answered(at.nanos(), fetched.clone())
            } else {
                inner.wanted.push((want, request));
                Sent::Awaiting
            };
        }
        if moved {
            inner.waiting.drain(..).for_each(Waker::wake);
        }
        moved
    }

    /// The requests whose answers the call does not carry, if there are any.
    pub(super) fn wanted(&self) -> Option<Wanted> {
        let wanted = std::mem::take(&mut self.inner().wanted);
        (!wanted.is_empty()).then(|| Wanted::new(wanted))
    }
}

/// Waits until the answer of a request is there.
struct Awaited(Fetching, u32);

#[wasmtime_wasi::async_trait]
impl Pollable for Awaited {
    async fn ready(&mut self) {
        std::future::poll_fn(|context| {
            let mut inner = self.0.inner();
            if let Some(Sent::Writing(..) | Sent::Awaiting) = inner.sent.get(&self.1) {
                inner.waiting.push(context.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(())
        })
        .await;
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
    let (asked, body) = match asked(request) {
        Ok(asked) => asked,
        Err(code) => return Ok((Err(code),)),
    };
    let future = visitor.table.push(HostFutureIncomingResponse::Consumed)?;
    let sent = Sent::Writing(asked, body, Vec::new());
    let _none = visitor.fetching.inner().sent.insert(future.rep(), sent);
    Ok((Ok(future),))
}

/// `request` as a shard keeps one, and the body that the handler writes.
fn asked(request: HostOutgoingRequest) -> Result<(Request, Option<HyperOutgoingBody>), ErrorCode> {
    let method = match request.method {
        types::Method::Get => Method::Get,
        types::Method::Head => Method::Head,
        types::Method::Post => Method::Post,
        types::Method::Put => Method::Put,
        types::Method::Patch => Method::Patch,
        types::Method::Delete => Method::Delete,
        types::Method::Other(name) if name == "QUERY" => Method::Query,
        _ => return Err(ErrorCode::HttpRequestMethodInvalid),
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
    Ok((asked, request.body))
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
        let response = match fetched {
            Ok(response) => response,
            Err(why) => return Ok((Some(Ok(Err(code(why)))),)),
        };
        let (status, headers, body) = response.into_parts();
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
fn code(why: Unanswered) -> ErrorCode {
    match why {
        Unanswered::Forbidden => ErrorCode::HttpRequestDenied,
        Unanswered::TimedOut => ErrorCode::ConnectionTimeout,
        Unanswered::TooLarge => ErrorCode::HttpResponseBodySize(None),
        _ => ErrorCode::DestinationUnavailable,
    }
}
