//! An app's HTTP handler: a component that exports
//! `wasi:http/incoming-handler` takes the requests to its app's mount.
//!
//! The handler runs as a procedure does, on every replica alike, so the
//! world it sees holds still:
//!
//! - its wall clock reads the moment the call runs at, from which its monotonic
//!   one counts; both stand still, and a wait on the monotonic clock that has
//!   not passed fails the call ([`Waited`]);
//! - `wasi:random` is seeded from the call, the same on every replica,
//!   so it is no source of secrets;
//! - it may not send HTTP requests itself (it asks for them as outcalls),
//!   has no files, sockets, environment or arguments, and what it prints
//!   goes nowhere.
//!
//! Its request is the call's argument ([`Incoming`]), and its reply the
//! response ([`Response`]), its body read as the handler writes it.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes, Frame};
use oleaph_storage::{Answers, Bodies, Call, Calling, Deadline, Header, Incoming, Response};
use rand::rngs::StdRng;
use rand::{SeedableRng as _, TryRng};
use wasmtime::component::{HasData, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Engine, ResourceLimiter, Store};
use wasmtime_wasi::clocks::{
    HostMonotonicClock, HostWallClock, WasiClocksCtxView, WasiClocksView as _,
};
use wasmtime_wasi::p2::DynPollable;
use wasmtime_wasi::p2::bindings::clocks::monotonic_clock;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::bindings::ProxyPre;
use wasmtime_wasi_http::p2::bindings::http::types::{ErrorCode, Scheme};
use wasmtime_wasi_http::p2::body::HyperOutgoingBody;
use wasmtime_wasi_http::{
    RequestOptions, WasiBody, WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks, WasiHttpView,
};

use crate::host::printed::Stream;
use crate::host::results;
use crate::host::standing::{Own, Standing};
use crate::host::{Host, Hosting, Procedures, charge_log};
use crate::mailbox::Mailbox;
use crate::{Ran, Refused, done};

pub(crate) use self::fetch::Fetching;

mod fetch;

/// The most bytes a handler may ask `wasi:random` for at once.
const MOST_RANDOM: u64 = 1 << 16;

/// How many times in a row a handler may wake itself without asking the
/// host anything, as it yields to read its response's body: past them it
/// stalls.
const MOST_WAKES: u32 = 1 << 20;

/// What a store holds while a handler runs: a call's store data, and the
/// WASI it sees.
pub(crate) struct Visitor {
    host: Host,
    wasi: WasiCtx,
    http: WasiHttpCtx,
    table: ResourceTable,
    sealed: Sealed,
    fetching: Fetching,
}

impl Hosting for Visitor {
    fn host(&mut self) -> &mut Host {
        &mut self.host
    }
}

impl WasiView for Visitor {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for Visitor {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.sealed,
        }
    }
}

/// The linker of handlers: the `oleaph:db` imports a procedure has, and
/// the WASI of an HTTP proxy, its monotonic clock standing still.
pub(crate) fn linker(engine: &Engine) -> Linker<Visitor> {
    let mut linker = Linker::new(engine);
    let defined = link(&mut linker);
    debug_assert!(
        defined.is_ok(),
        "the imports are defined once, then the clock again"
    );
    linker
}

/// Adds every import of a handler to `linker`.
fn link(linker: &mut Linker<Visitor>) -> wasmtime::Result<()> {
    Procedures::add_to_linker::<Visitor, HasSelf<Host>>(linker, |visitor| &mut visitor.host)?;
    charge_log(linker)?;
    results::link(linker)?;
    wasmtime_wasi::p2::add_to_linker_async(linker)?;
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(linker)?;
    let _shadowing = linker.allow_shadowing(true);
    monotonic_clock::add_to_linker::<Visitor, Still>(linker, |visitor| Halted(visitor.clocks()))?;
    linker
        .instance(OUTGOING)?
        .func_wrap("handle", fetch::handle)?;
    let mut types = linker.instance(TYPES)?;
    types.func_wrap(SUBSCRIBE, fetch::subscribe)?;
    types.func_wrap(GET, fetch::get)?;
    let _defined = linker.allow_shadowing(false);
    Ok(())
}

/// The monotonic clock a handler waits on: it stands still at the call's
/// moment.
struct Still;

impl HasData for Still {
    type Data<'a> = Halted<'a>;
}

/// The clocks of a handler's store, as [`Still`] serves them.
struct Halted<'a>(WasiClocksCtxView<'a>);

impl monotonic_clock::Host for Halted<'_> {
    fn now(&mut self) -> wasmtime::Result<monotonic_clock::Instant> {
        monotonic_clock::Host::now(&mut self.0)
    }

    fn resolution(&mut self) -> wasmtime::Result<monotonic_clock::Duration> {
        monotonic_clock::Host::resolution(&mut self.0)
    }

    /// Ready at once for a moment that came: a moment to come never
    /// comes, and so fails the call.
    fn subscribe_instant(
        &mut self,
        when: monotonic_clock::Instant,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        if when > monotonic_clock::Host::now(&mut self.0)? {
            return Err(Waited.into());
        }
        monotonic_clock::Host::subscribe_duration(&mut self.0, 0)
    }

    /// Ready at once for no wait, as a handler polls without blocking:
    /// any other fails the call.
    fn subscribe_duration(
        &mut self,
        when: monotonic_clock::Duration,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        if when > 0 {
            return Err(Waited.into());
        }
        monotonic_clock::Host::subscribe_duration(&mut self.0, 0)
    }
}

/// The interface whose `handle` sends a handler's HTTP requests.
const OUTGOING: &str = "wasi:http/outgoing-handler@0.2.12";

/// The interface whose future answers are waited for and taken here.
const TYPES: &str = "wasi:http/types@0.2.12";
const SUBSCRIBE: &str = "[method]future-incoming-response.subscribe";
const GET: &str = "[method]future-incoming-response.get";

/// Why a handler stopped: it waited on the clock, which stands still.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the handler waited on the clock")]
pub(crate) struct Waited;

/// A clock that reads one moment, in nanoseconds since the Unix epoch, and
/// notes that someone asked for it.
///
/// It moves on to when an answer came, once the handler hears that one.
#[derive(Debug, Clone)]
struct Frozen {
    /// When the call was first run.
    began: u64,
    now: Arc<AtomicU64>,
    standing: Standing,
}

/// Draws from `T`, and notes that someone did.
struct Drawn<T>(T, Standing);

impl<T: TryRng> TryRng for Drawn<T> {
    type Error = T::Error;

    fn try_next_u32(&mut self) -> Result<u32, T::Error> {
        self.1.asked(Own::Chance);
        self.0.try_next_u32()
    }

    fn try_next_u64(&mut self) -> Result<u64, T::Error> {
        self.1.asked(Own::Chance);
        self.0.try_next_u64()
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), T::Error> {
        self.1.asked(Own::Chance);
        self.0.try_fill_bytes(dst)
    }
}

impl HostWallClock for Frozen {
    fn resolution(&self) -> std::time::Duration {
        std::time::Duration::from_millis(1)
    }

    fn now(&self) -> std::time::Duration {
        self.standing.asked(Own::Time);
        std::time::Duration::from_nanos(self.now.load(Ordering::Relaxed))
    }
}

impl HostMonotonicClock for Frozen {
    fn resolution(&self) -> u64 {
        1_000_000
    }

    /// It counts from when the call runs, and stands still with it. So it says
    /// nothing of what time it is, and a runtime may ask it as it starts.
    fn now(&self) -> u64 {
        self.now.load(Ordering::Relaxed).saturating_sub(self.began)
    }
}

/// The hooks of a handler's HTTP: it sends nothing.
struct Sealed;

impl WasiHttpHooks for Sealed {
    fn send_request(
        &mut self,
        _request: http::Request<WasiBody>,
        _options: Option<RequestOptions>,
        _sent: Box<dyn Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>,
    ) -> Box<
        dyn Future<
                Output = Result<
                    (
                        http::Response<WasiBody>,
                        Box<dyn Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>,
                    ),
                    wasmtime_wasi_http::Error,
                >,
            > + Send,
    > {
        Box::new(std::future::ready(Err(
            wasmtime_wasi_http::Error::HttpRequestDenied,
        )))
    }
}

impl Visitor {
    /// A handler's store data for a call, its host's `host`: WASI that reads
    /// the call's moment and draws randomness from `seed`, that of the call
    /// ([`seed`]), and that writes what it prints where the host says.
    pub(crate) fn new(host: Host, seed: [u8; 32], answers: Option<&Answers>) -> Self {
        let began = answers.and_then(Answers::began);
        let began = began.unwrap_or_else(|| host.moment()).nanos();
        let now = Arc::new(AtomicU64::new(began));
        let fetching = Fetching::new(answers.cloned(), Arc::clone(&now));
        let clock = Frozen {
            began,
            now,
            standing: host.standing().clone(),
        };
        let drawn = |from| Drawn(StdRng::from_seed(from), host.standing().clone());
        let mut wasi = WasiCtx::builder();
        let _built = wasi
            .wall_clock(clock.clone())
            .monotonic_clock(clock)
            .secure_random(drawn(seed))
            .insecure_random(drawn(seed.map(|byte| !byte)))
            .insecure_random_seed(u128::from_le_bytes(
                seed.first_chunk().copied().unwrap_or_default(),
            ))
            .max_random_size(MOST_RANDOM)
            .stdout(host.prints(Stream::Out))
            .stderr(host.prints(Stream::Err));
        Self {
            host,
            wasi: wasi.build(),
            http: WasiHttpCtx::new(),
            table: ResourceTable::new(),
            sealed: Sealed,
            fetching,
        }
    }

    /// The HTTP requests that it sends.
    pub(crate) fn fetching(&self) -> Fetching {
        self.fetching.clone()
    }

    /// What limits the store's memory.
    pub(crate) fn limits(&mut self) -> &mut dyn ResourceLimiter {
        self.host.limits()
    }
}

/// What sets the seed of a call's randomness apart from its other draws.
const SEEDED: &str = "oleaph 2026-12 randomness of a handler";

/// The seed of the randomness of `call`, run at `now`: the same on every
/// replica, and another for each call, as each has a number of its own, and
/// for each moment.
pub(crate) fn seed(call: &Call, now: Deadline) -> [u8; 32] {
    blake3::derive_key(SEEDED, &call.draws(now).unwrap_or_default())
}

/// The request `incoming` asks a handler, as hyper has it: `None` when a
/// part is not one HTTP allows.
pub(crate) fn request(incoming: Incoming) -> Option<http::Request<WasiBody>> {
    let (method, target, headers, body) = incoming.into_parts();
    let authority = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .and_then(|(_, value)| std::str::from_utf8(value).ok())
        .unwrap_or("localhost");
    let mut builder = http::Request::builder()
        .method(method.to_string().as_str())
        .uri(format!("http://{authority}{target}"));
    for (name, value) in &headers {
        builder = builder.header(name.as_ref(), value.as_slice());
    }
    let body = Full::new(Bytes::from(body))
        .map_err(|never| match never {})
        .boxed_unsync();
    builder.body(body).ok()
}

/// What a handler sets as its response.
type Set = Arc<Mutex<Option<Result<hyper::Response<HyperOutgoingBody>, ErrorCode>>>>;

/// Runs `handler` in `store` with `request`, whose response may be as
/// large as `bodies` lets it, doing each errand the host
/// leaves in `mailbox` on `session` while they are within `fuel`, and reads
/// the response it sets as it writes it: the response, or what the call came to instead.
pub(crate) fn serve(
    store: &mut Store<Visitor>,
    handler: &ProxyPre<Visitor>,
    (request, bodies): (http::Request<WasiBody>, Bodies),
    (mailbox, call, session): (&Mailbox, &Call, &mut Calling<'_, '_>),
    fuel: u64,
) -> Result<Response, Ran> {
    let set = Set::default();
    let fetching = store.data().fetching();
    let Ok((incoming, out)) = handed(store.data_mut(), request, Arc::clone(&set)) else {
        return Err(Ran::Refused(Refused::Unasked));
    };
    let handling = async {
        let proxy = handler.instantiate_async(&mut *store).await?;
        proxy
            .wasi_http_incoming_handler()
            .call_handle(&mut *store, incoming, out)
            .await
    };
    let mut handling = pin!(handling);
    let mut reading = pin!(read(&set, bodies));
    let mut ended = false;
    let mut read_out = None;
    let woken = Arc::new(Woken::default());
    let waking = Waker::from(Arc::clone(&woken));
    let mut context = Context::from_waker(&waking);
    let mut wakes = 0_u32;
    loop {
        if !ended {
            match handling.as_mut().poll(&mut context) {
                Poll::Ready(Err(error)) => return Err(Ran::Trapped(error)),
                Poll::Ready(Ok(())) => ended = true,
                Poll::Pending => {}
            }
        }
        if read_out.is_none()
            && let Poll::Ready(ran) = reading.as_mut().poll(&mut context)
        {
            read_out = Some(ran);
        }
        // Done once the handler ended, its writes with it, and its
        // response was read whole.
        if ended && let Some(ran) = read_out.take() {
            return ran;
        }
        if let Some(errand) = mailbox.asked() {
            wakes = 0;
            done(errand, (session, call), fuel)?;
        } else if fetching.moves(&mut context) {
            wakes = 0;
        } else if woken.taken() && wakes < MOST_WAKES {
            wakes = wakes.saturating_add(1);
        } else if ended {
            return Err(Ran::Refused(Refused::Unanswered));
        } else if let Some(wanted) = fetching.wanted() {
            return Err(Ran::Wants(wanted));
        } else {
            return Err(Ran::Refused(Refused::Stalled));
        }
    }
}

/// `request` as the handler takes it, and where it sets its response, as
/// it lands in `set`.
fn handed(
    visitor: &mut Visitor,
    request: http::Request<WasiBody>,
    set: Set,
) -> wasmtime::Result<(
    Resource<wasmtime_wasi_http::p2::types::HostIncomingRequest>,
    Resource<wasmtime_wasi_http::p2::types::HostResponseOutparam>,
)> {
    let incoming = visitor.http().new_incoming_request(Scheme::Http, request)?;
    let out = visitor
        .http()
        .new_response_outparam_from_callback(move |response| {
            *set.lock().unwrap_or_else(PoisonError::into_inner) = Some(response);
        })?;
    Ok((incoming, out))
}

/// Whether a waker was woken since it was last asked.
#[derive(Debug, Default)]
struct Woken(AtomicBool);

impl Woken {
    fn taken(&self) -> bool {
        self.0.swap(false, Ordering::Relaxed)
    }
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The response a handler sets in `set`, its body read as it is written,
/// as far as `bodies` lets it be: what the call replies.
async fn read(set: &Set, bodies: Bodies) -> Result<Response, Ran> {
    let response = std::future::poll_fn(|_| {
        let taken = set.lock().unwrap_or_else(PoisonError::into_inner).take();
        taken.map_or(Poll::Pending, Poll::Ready)
    })
    .await;
    let Ok(response) = response else {
        return Err(Ran::Refused(Refused::Unanswered));
    };
    let (parts, mut body) = response.into_parts();
    let mut read = Vec::new();
    while let Some(frame) =
        std::future::poll_fn(|context| Pin::new(&mut body).poll_frame(context)).await
    {
        let Ok(data) = frame.map(Frame::into_data) else {
            return Err(Ran::Refused(Refused::Unanswered));
        };
        // Trailers end the body; they are not passed on.
        let Ok(data) = data else { break };
        if read.len().saturating_add(data.len()) > bodies.response() {
            return Err(Ran::Refused(Refused::TooLarge));
        }
        read.extend_from_slice(&data);
    }
    let headers: Vec<Header> = parts
        .headers
        .iter()
        .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()))
        .collect();
    Ok(Response::new(parts.status.as_u16(), headers, read))
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::{SeedableRng as _, TryRng};

    use super::Drawn;
    use crate::host::standing::{Own, Standing, Stands};

    #[test]
    fn what_is_drawn_is_noted_and_as_its_source_gives_it() {
        /// What `draw` gives of a source, and how what asked for it stands.
        fn drawn<T: PartialEq + std::fmt::Debug>(
            draw: impl Fn(&mut dyn TryRng<Error = std::convert::Infallible>) -> T,
        ) {
            let source = || StdRng::from_seed([7; 32]);
            let standing = Standing::default();
            let mut noted = Drawn(source(), standing.clone());
            assert_eq!(draw(&mut noted), draw(&mut source()));
            assert_eq!(standing.now(), Stands::Asked(Own::Chance));
        }
        drawn(|from| from.try_next_u32());
        drawn(|from| from.try_next_u64());
        drawn(|from| {
            let mut bytes = [0; 9];
            from.try_fill_bytes(&mut bytes).map(|()| bytes)
        });
    }
}
