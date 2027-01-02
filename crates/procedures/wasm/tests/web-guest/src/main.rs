//! An HTTP handler the tests of `oleaph-wasm` call, written with axum:
//! one route for each thing a handler may do or try, and a procedure that
//! takes the firing of the timers it sets.

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_procedure::{Call, Card, Every, Failed, Fired, Map, Procedures, Raw, Timer, handling};

/// The count, under the key `count` of the app's area.
fn counts() -> Map<Raw, i64> {
    Map::whole()
}

/// The count, as it is.
fn count() -> Result<i64, StatusCode> {
    handling()
        .get(&counts(), &Raw::new("count"))
        .map(Option::unwrap_or_default)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Adds one to the count: a `GET` may not.
fn counted() -> Result<String, StatusCode> {
    handling()
        .add(&counts(), &Raw::new("count"), 1)
        .map(|sum| sum.to_string())
        .map_err(|_| StatusCode::FORBIDDEN)
}

/// The notes, under whose they are and their number.
fn notes() -> Map<(u64, u64), String> {
    Map::named("notes")
}

/// Keeps `text` as the note `at`.
fn wrote(at: (u64, u64), text: &String) -> Result<&'static str, StatusCode> {
    handling()
        .put(&notes(), &at, text)
        .map(|_before| "kept")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// The keys that keep what [`drew`] drew.
const DRAWN: [&str; 2] = ["count", "drawn"];

/// Draws a number that nobody knows ahead, and keeps it under each of [`DRAWN`].
fn drew() -> Result<String, StatusCode> {
    let mut bytes = [0_u8; 4];
    let _filled = wstd::rand::get_random_bytes(&mut bytes);
    let drawn = i64::from(u32::from_le_bytes(bytes));
    for key in DRAWN {
        let _before = handling()
            .put(&counts(), &Raw::new(key), &drawn)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    Ok(drawn.to_string())
}

/// What each of [`DRAWN`] holds.
fn drawn() -> Result<String, StatusCode> {
    let held = DRAWN.map(|key| handling().get(&counts(), &Raw::new(key)));
    let [one, other] = held.map(|held| held.map(Option::unwrap_or_default));
    let failed = |_| StatusCode::INTERNAL_SERVER_ERROR;
    Ok(format!(
        "{} {}",
        one.map_err(failed)?,
        other.map_err(failed)?
    ))
}

/// The notes of `whose` that `query` finds, best first, a line each, or why
/// it was not searched.
fn found(whose: u64, query: &str) -> (StatusCode, String) {
    let theirs = (whose, 0)..=(whose, u64::MAX);
    match handling().search(&notes(), query, &theirs, 10) {
        Ok(hits) => {
            let lines = hits.iter().map(|hit| {
                let ((_, note), score) = (hit.key(), hit.score());
                format!("{note} #{} {score} {}\n", hit.passage(), hit.text())
            });
            (StatusCode::OK, lines.collect())
        }
        Err(refused) => (StatusCode::CONFLICT, refused.to_string()),
    }
}

/// Sets a timer for the moment `at`, in milliseconds, whose firing adds
/// ten to the count.
fn later(at: &str) -> Result<&'static str, StatusCode> {
    let at = at.trim().parse().map_err(|_| StatusCode::BAD_REQUEST)?;
    let timer = Timer::new(at, "rang").context(b"later".to_vec());
    handling()
        .schedule(timer)
        .map(|()| "set")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Answers a `WebSocket`'s events: it opens, listening on `room`, and
/// answers each message with who said it.
fn room(events: &[u8]) -> impl axum::response::IntoResponse + use<> {
    let subscribe = r#"c:{"type":"subscribe","channel":"room"}"#;
    let answer = if events.starts_with(b"OPEN") {
        format!("OPEN\r\nTEXT {:x}\r\n{subscribe}\r\n", subscribe.len())
    } else if events.starts_with(b"TEXT") {
        let said = format!("m:{:?}", handling().caller());
        format!("TEXT {:x}\r\n{said}\r\n", said.len())
    } else {
        String::new()
    };
    let headers = [
        ("content-type", "application/websocket-events"),
        ("sec-websocket-extensions", "grip"),
    ];
    (headers, answer)
}

/// Publishes `said` on `room`.
fn say(said: String) -> Result<&'static str, StatusCode> {
    handling()
        .publish("room", said)
        .map(|()| "said")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// A job that adds a hundred to the count every second once started.
const COUNTING: Every = Every::new(
    "count",
    match NonZeroU64::new(1_000) {
        Some(period) => period,
        None => NonZeroU64::MIN,
    },
);

/// Starts the job (`POST`) or stops it (`DELETE`), as `act` does.
fn counting(
    act: fn(&Every, &mut oleaph_procedure::Update<'_>) -> Result<(), oleaph_procedure::Error>,
) -> Result<&'static str, StatusCode> {
    act(&COUNTING, &mut handling())
        .map(|()| "done")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// The procedures that take what the handler sent.
struct Replies;

impl Procedures for Replies {
    fn catalog() -> Vec<Card> {
        vec![
            Card::update("rang", "Takes a timer's firing: adds ten to the count.").reads(&counts()),
        ]
    }

    fn call(mut call: Call) -> Result<Vec<u8>, Failed> {
        let job = |update: &mut oleaph_procedure::Update<'_>, _due| {
            let _sum = update.add(&counts(), &Raw::new("count"), 100)?;
            Ok(())
        };
        if let Some(answered) = COUNTING.answer(&mut call, job) {
            return answered;
        }
        match call.name() {
            // A timer's firing: adds ten to the count, and tells `room`.
            "rang" => {
                let context = Fired::of(call.args())?.context.to_vec();
                let mut update = call.update();
                let sum = update.add(&counts(), &Raw::new("count"), 10)?;
                update.publish("room", format!("rang {sum}"))?;
                Ok([context, format!(" {sum}").into_bytes()].concat())
            }
            // Waits on the clock, which moves on for it.
            "wait" => {
                wasip2::clocks::monotonic_clock::subscribe_duration(1).block();
                Ok(b"waited".to_vec())
            }
            // What the server its argument names answers to an order.
            "pays" => {
                let url = call.args().first().map(|url| String::from_utf8_lossy(url));
                let url = url.unwrap_or_default().into_owned();
                let paid = wstd::runtime::block_on(posted(&url, "order".to_owned()));
                paid.map(String::into_bytes)
                    .map_err(|status| Failed::with(status.to_string()))
            }
            _ => Err(Failed::with("no such procedure")),
        }
    }
}

oleaph_procedure::procedures!(Replies);

/// The one file that a version has. A test makes another version of the
/// component by writing another name of the same length over it.
static FILE: &str = "the-file-of-one";

/// The file `name`, if it is the one of this version: an earlier one may have
/// it otherwise.
async fn left(
    Path(name): Path<String>,
) -> Result<String, (StatusCode, [(&'static str, &'static str); 1])> {
    if std::hint::black_box(FILE) == name {
        Ok(name)
    } else {
        Err((StatusCode::NOT_FOUND, [("oleaph-earlier", "ask")]))
    }
}

/// What the server at `url` answers to a `POST` of `body`.
async fn posted(url: &str, body: String) -> Result<String, StatusCode> {
    let request = wstd::http::Request::post(url)
        .body(wstd::http::Body::from(body))
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let answer = wstd::http::Client::new().send(request).await;
    let mut answer = answer.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let said = answer.body_mut().str_contents().await;
    let said = said.map_err(|_| StatusCode::BAD_GATEWAY)?.to_owned();
    if answer.status().is_success() {
        Ok(said)
    } else {
        Err(StatusCode::PAYMENT_REQUIRED)
    }
}

/// What a model answers to `question`, which is written down before it is asked,
/// and then its answer over it.
async fn tells(line: u64, question: String) -> Result<String, StatusCode> {
    let _wrote = wrote((line, 0), &question)?;
    let url = "http://models.internal/v1/chat/completions";
    let answer = posted(url, question).await?;
    let _wrote = wrote((line, 0), &answer)?;
    Ok(answer)
}

/// Buys the seat `seat` with the server at `url`, by a number drawn for it,
/// unless somebody has the seat.
async fn buys(seat: u64, url: String) -> Result<String, (StatusCode, String)> {
    let failed = |status: StatusCode| (status, "no seat".to_owned());
    let broken = |_| failed(StatusCode::INTERNAL_SERVER_ERROR);
    let _price = count().map_err(failed)?;
    if handling()
        .get(&notes(), &(seat, 0))
        .map_err(broken)?
        .is_some()
    {
        return Err((StatusCode::CONFLICT, "taken".to_owned()));
    }
    let _wrote = wrote((seat, 0), &url).map_err(failed)?;
    let mut order = [0_u8; 8];
    let _filled = wstd::rand::get_random_bytes(&mut order);
    let order = format!("{seat} {order:02x?}");
    posted(&url, order).await.map_err(failed)
}

/// What the server at `port` of this machine says a seat costs.
async fn priced(port: u16) -> Result<String, StatusCode> {
    let gone = |_| StatusCode::BAD_GATEWAY;
    let request = wstd::http::Request::get(format!("http://127.0.0.1:{port}/price"))
        .body(wstd::http::Body::empty())
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let answer = wstd::http::Client::new().send(request).await;
    let mut body = answer.map_err(gone)?.into_body();
    Ok(body.str_contents().await.map_err(gone)?.to_owned())
}

/// What the server at `url` answers to a body of `len` bytes, and when that came,
/// by the clock that counts from when the call ran.
async fn bulk(len: usize, url: String) -> Result<String, StatusCode> {
    let said = posted(&url, "x".repeat(len)).await?;
    let now = wasip2::clocks::monotonic_clock::now();
    Ok(format!("{said} at {now}"))
}

/// How many of three orders, the next once the last was answered, the server at
/// `url` answers before `most` milliseconds are over, and when that is.
async fn within(most: u64, url: &str) -> String {
    let answered = AtomicU8::new(0);
    let orders = async {
        for _ in 0..3 {
            let _said = posted(url, "within".to_owned()).await;
            let _before = answered.fetch_add(1, Ordering::Relaxed);
        }
    };
    let over = async {
        wstd::task::sleep(Duration::from_millis(most).into()).await;
    };
    futures_lite::future::or(orders, over).await;
    let now = Duration::from_nanos(wasip2::clocks::monotonic_clock::now());
    format!("{} at {now:?}", answered.load(Ordering::Relaxed))
}

/// What two servers at `urls`, a line each, answer when asked at once.
async fn both(urls: String) -> Result<String, StatusCode> {
    let mut urls = urls.lines();
    let mut next = || posted(urls.next().unwrap_or_default(), "both".to_owned());
    let (one, other) = futures_lite::future::zip(next(), next()).await;
    Ok(format!("{} {}", one?, other?))
}

/// The name of [`FILE`], on a page that a node may keep for a minute.
async fn page() -> impl axum::response::IntoResponse {
    let keeps = [("cdn-cache-control", "max-age=60")];
    (keeps, std::hint::black_box(FILE))
}

/// The count, on a page that a node may keep while nothing it read changes.
async fn tally() -> impl axum::response::IntoResponse {
    let keeps = [("oleaph-kept-while", "*")];
    (keeps, count().map(|count| count.to_string()))
}

#[wstd_axum::http_server]
fn main() -> Router {
    Router::new()
        .route("/", get(|| async { "hello" }))
        .route(
            "/.well-known/oleaph-domains",
            get(|| async { "site.example\n" }),
        )
        .route(
            "/domain",
            get(|told: HeaderMap| async move {
                let named = told.get("x-forwarded-host");
                let named = named.and_then(|named| named.to_str().ok());
                named.unwrap_or("none").to_owned()
            }),
        )
        .route("/tally", get(tally))
        .route(
            "/count",
            get(|| async { count().map(|count| count.to_string()) }).post(|| async { counted() }),
        )
        .route("/add", get(|| async { counted() }))
        .route(
            "/notes/{whose}/{note}",
            axum::routing::post(|Path(at): Path<(u64, u64)>, text: String| async move {
                wrote(at, &text)
            }),
        )
        .route(
            "/find/{whose}/{query}",
            get(|Path((whose, query)): Path<(u64, String)>| async move { found(whose, &query) })
                .post(
                    |Path((whose, query)): Path<(u64, String)>| async move { found(whose, &query) },
                ),
        )
        .route(
            "/caller",
            get(|| async { format!("{:?}", handling().caller()) }),
        )
        .route(
            "/now",
            get(|| async {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                let monotonic = wasip2::clocks::monotonic_clock::now();
                format!("{} {monotonic}", now.as_millis())
            }),
        )
        .route(
            "/random",
            get(|| async {
                let mut bytes = [0_u8; 8];
                let _filled = wstd::rand::get_random_bytes(&mut bytes);
                format!("{bytes:02x?}")
            }),
        )
        .route("/draw", get(|| async { drawn() }).post(|| async { drew() }))
        .route(
            "/sleep",
            get(|| async {
                let began = SystemTime::now();
                wstd::task::sleep(Duration::from_secs(1).into()).await;
                let slept = SystemTime::now().duration_since(began);
                slept.map_or_else(|_| "back".to_owned(), |slept| format!("{slept:?}"))
            }),
        )
        .route(
            "/for-good",
            get(|| async {
                wasip2::clocks::monotonic_clock::subscribe_duration(u64::MAX).block();
                "over"
            }),
        )
        .route(
            "/wait-now",
            get(|| async {
                wstd::task::sleep_until(wstd::time::Instant::now()).await;
                wstd::task::sleep(Duration::ZERO.into()).await;
                let past = wasip2::clocks::monotonic_clock::now().saturating_sub(1);
                wasip2::clocks::monotonic_clock::subscribe_instant(past).block();
                "waited"
            }),
        )
        .route(
            "/resolution",
            get(|| async {
                let wall = wasip2::clocks::wall_clock::resolution();
                let monotonic = wasip2::clocks::monotonic_clock::resolution();
                format!("{}.{:09} {monotonic}", wall.seconds, wall.nanoseconds)
            }),
        )
        .route(
            "/panic",
            get(|| async {
                panic!("the handler gave up");
                #[expect(unreachable_code, reason = "a route must answer something")]
                ""
            }),
        )
        .route(
            "/long",
            get(|| async {
                let part = axum::body::Bytes::from(vec![b'x'; 100 << 10]);
                let parts = (0..9).map(move |_| Ok::<_, std::convert::Infallible>(part.clone()));
                axum::body::Body::from_stream(futures_lite::stream::iter(parts))
            }),
        )
        .route("/left/{name}", get(left))
        .route("/page", get(page))
        .route("/full", get(|| async { vec![b'x'; 1 << 20] }))
        .route("/big", get(|| async { vec![b'x'; 2 << 20] }))
        .route(
            "/echo",
            axum::routing::post(|body: String| async move { body }),
        )
        .route(
            "/fetch",
            get(|| async {
                let request = wstd::http::Request::get("https://example.com/")
                    .body(wstd::http::Body::empty())
                    .map_err(|_| StatusCode::BAD_REQUEST)?;
                match wstd::http::Client::new().send(request).await {
                    Ok(_) => Ok("sent"),
                    Err(_) => Err(StatusCode::BAD_GATEWAY),
                }
            }),
        )
        .route(
            "/price/{port}",
            get(|Path(port): Path<u16>| async move { priced(port).await }),
        )
        .route(
            "/buy/{seat}",
            axum::routing::post(|Path(seat): Path<u64>, url: String| async move {
                buys(seat, url).await
            }),
        )
        .route(
            "/ask/{line}",
            axum::routing::post(|Path(line): Path<u64>, question: String| async move {
                tells(line, question).await
            }),
        )
        .route(
            "/bulk/{len}",
            axum::routing::post(|Path(len): Path<usize>, url: String| async move {
                bulk(len, url).await
            }),
        )
        .route(
            "/within/{most}",
            axum::routing::post(|Path(most): Path<u64>, url: String| async move {
                within(most, &url).await
            }),
        )
        .route(
            "/both",
            axum::routing::post(|urls: String| async move { both(urls).await }),
        )
        .route(
            "/later",
            axum::routing::post(|at: String| async move { later(&at) }),
        )
        .route(
            "/room",
            axum::routing::post(|events: axum::body::Bytes| async move { room(&events) }),
        )
        .route(
            "/say",
            axum::routing::post(|said: String| async move { say(said) }),
        )
        .route(
            "/every",
            axum::routing::post(|| async { counting(Every::start) })
                .delete(|| async { counting(Every::stop) }),
        )
}
