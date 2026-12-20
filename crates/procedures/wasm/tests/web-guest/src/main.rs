//! An HTTP handler the tests of `oleaph-wasm` call, written with axum:
//! one route for each thing a handler may do or try.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;

wit_bindgen::generate!({
    path: "../../wit",
    world: "handler",
});

use oleaph::db::keys;

/// The count under `count`, read as it is.
fn count() -> Result<i64, StatusCode> {
    match keys::get(b"count") {
        Ok(Some(held)) => String::from_utf8_lossy(&held)
            .parse()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
        Ok(None) => Ok(0),
        Err(_) => Err(StatusCode::FORBIDDEN),
    }
}

/// Adds one to the count: a `GET` may not.
fn counted() -> Result<String, StatusCode> {
    keys::add(b"count", 1)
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
        .route(
            "/now",
            get(|| async {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                now.as_millis().to_string()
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
        .route("/big", get(|| async { vec![b'x'; 2 << 20] }))
        .route("/echo", axum::routing::post(|body: String| async move { body }))
}
