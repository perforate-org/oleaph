//! An HTTP handler the tests of `oleaph-wasm` call, written with axum:
//! one route for each thing a handler may do or try.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use oleaph_procedure::{Map, Raw, handling};

/// The count, under the key `count` of the app's space.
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

#[wstd_axum::http_server]
fn main() -> Router {
    Router::new()
        .route("/", get(|| async { "hello" }))
        .route(
            "/count",
            get(|| async { count().map(|count| count.to_string()) }).post(|| async { counted() }),
        )
        .route("/add", get(|| async { counted() }))
        .route("/caller", get(|| async { format!("{:?}", handling().caller()) }))
        .route(
            "/now",
            get(|| async {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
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
        .route(
            "/sleep",
            get(|| async {
                wstd::task::sleep(Duration::from_secs(1).into()).await;
                "slept"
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
        .route("/full", get(|| async { vec![b'x'; 1 << 20] }))
        .route("/big", get(|| async { vec![b'x'; 2 << 20] }))
        .route("/echo", axum::routing::post(|body: String| async move { body }))
}
