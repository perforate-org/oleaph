//! A picture that everyone paints. This is the whole app: the database runs
//! it, on every member of the committee alike, and keeps what it writes.

use axum::body::Bytes;
use axum::extract::Query;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use ic_principal::Principal;
use oleaph_procedure::{Call, Error, Failed, Map, Procedures, Update, handling};
use serde::{Deserialize, Serialize};

/// How many cells the picture has: 128 rows of 128.
const CELLS: usize = 128 * 128;
/// How many cells are kept together, as one value: two rows.
const TILE: usize = 256;
/// How many tiles there are.
const TILES: u32 = 64;
/// Of how many painters it tells at once.
const PAINTERS: u32 = 1_000;
/// The bytes of a cell: its color, how often it was painted, and by whom
/// last.
const CELL: usize = 8;

/// The colors, as CSS writes them. The first is that of a cell nobody
/// painted.
static PALETTE: &str = concat!(
    "#f4f1ea", "#1d1d1f", "#6e6e73", "#ffffff", "#d92d20", "#f77f00", "#fcbf49", "#ffe8a3",
    "#2f9e44", "#8ce07b", "#0b7285", "#4cc9f0", "#1c4fd8", "#7b2cbf", "#f06292", "#8d5524",
);
/// The bytes of one of them.
const COLOR: usize = 7;

/// What someone asks to paint.
#[derive(Deserialize)]
struct Asked {
    cell: usize,
    color: u8,
}

/// A cell that was painted: in what color, for the how manyth time, and by
/// which painter.
#[derive(Serialize)]
struct Stroke {
    cell: usize,
    color: &'static str,
    count: u32,
    painter: u32,
}

/// The picture, in tiles by their numbers.
fn tiles() -> Map<u32, Vec<u8>> {
    Map::named("tiles")
}

/// Whoever painted, by their numbers: the first is 1, as 0 is nobody.
fn painters() -> Map<u32, Vec<u8>> {
    Map::named("painters")
}

/// The number of each of them, by the bytes of their principal.
fn numbers() -> Map<Vec<u8>, u32> {
    Map::named("numbers")
}

/// The number of who asks: a new one, if they never painted. Every member of
/// the committee checked their signature itself, so no node can paint as
/// somebody else.
fn painter(db: &mut Update<'_>) -> Result<u32, Error> {
    let caller = db.caller();
    let Some(principal) = caller.principal().map(|named| named.as_bytes().to_vec()) else {
        return Ok(0);
    };
    if let Some(number) = db.get(&numbers(), &principal)? {
        return Ok(number);
    }
    let last = db.range_back(&painters(), &.., 1)?;
    let number = last.first().map_or(1, |(last, _)| last.saturating_add(1));
    db.put(&painters(), &number, &principal)?;
    db.put(&numbers(), &principal, &number)?;
    Ok(number)
}

/// Paints a cell, and tells everyone who watches.
fn paint(Asked { cell, color }: &Asked) -> Result<Option<Stroke>, Error> {
    let at = usize::from(*color) * COLOR;
    let (Some(named), true) = (PALETTE.get(at..at + COLOR), *cell < CELLS) else {
        return Ok(None);
    };
    let mut db = handling();
    let tile = u32::try_from(cell / TILE).unwrap_or_default();
    let mut cells = db
        .get(&tiles(), &tile)?
        .unwrap_or_else(|| vec![0; TILE * CELL]);
    let Some(held) = cells.as_chunks_mut::<CELL>().0.get_mut(cell % TILE) else {
        return Ok(None);
    };
    // The painter is the upper four bytes, the count the three after, and
    // the color the lowest.
    let painter = painter(&mut db)?;
    let count = (u64::from_le_bytes(*held) >> 8) & 0xff_ffff;
    let count = u32::try_from(count).unwrap_or_default().wrapping_add(1) & 0xff_ffff;
    let painted = u64::from(count) << 8 | u64::from(*color);
    *held = (u64::from(painter) << 32 | painted).to_le_bytes();
    db.put(&tiles(), &tile, &cells)?;
    let stroke = Stroke {
        cell: *cell,
        color: named,
        count,
        painter,
    };
    db.publish(
        "strokes",
        serde_json::to_string(&stroke).unwrap_or_default(),
    )?;
    Ok(Some(stroke))
}

/// `POST /strokes`: paints a cell.
async fn strokes(Json(asked): Json<Asked>) -> Result<Json<Stroke>, StatusCode> {
    match paint(&asked) {
        Ok(Some(stroke)) => Ok(Json(stroke)),
        Ok(None) => Err(StatusCode::UNPROCESSABLE_ENTITY),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// `GET /picture`: the colors, then every cell.
async fn picture() -> Result<impl IntoResponse, StatusCode> {
    let mut whole = PALETTE.as_bytes().to_vec();
    let start = whole.len();
    whole.resize(start + CELLS * CELL, 0);
    let held = handling().range(&tiles(), &.., TILES);
    for (tile, cells) in held.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? {
        let at = start + tile as usize * TILE * CELL;
        if let Some(place) = whole.get_mut(at..at + cells.len()) {
            place.copy_from_slice(&cells);
        }
    }
    // A page of any origin may look at it.
    Ok(([(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], whole))
}

/// Which painters to tell of: those numbered higher than this.
#[derive(Deserialize)]
struct After {
    after: u32,
}

/// `GET /painters?after=…`: the principals of the painters, in order.
async fn named(asked: Query<After>) -> Result<impl IntoResponse, StatusCode> {
    let from = asked.after.saturating_add(1);
    let held = handling().range(&painters(), &(from..), PAINTERS);
    let held = held.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let text = |principal: &[u8]| Principal::try_from_slice(principal).map(|named| named.to_text());
    let named: Result<Vec<String>, _> = held.iter().map(|(_, bytes)| text(bytes)).collect();
    let named = named.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(([(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], Json(named)))
}

/// `/live`: a `WebSocket` that hears of each stroke. The node keeps the
/// connection and asks what to do with it.
async fn live(events: Bytes) -> impl IntoResponse {
    let answer = if events.starts_with(b"OPEN\r\n") {
        let listen = r#"c:{"type":"subscribe","channel":"strokes"}"#;
        format!("OPEN\r\nTEXT {:x}\r\n{listen}\r\n", listen.len()).into()
    } else if events.starts_with(b"CLOSE") {
        // A close is answered with the same.
        events
    } else {
        Bytes::new()
    };
    let speaking = [
        (header::CONTENT_TYPE, "application/websocket-events"),
        (header::SEC_WEBSOCKET_EXTENSIONS, "grip"),
    ];
    (speaking, answer)
}

/// The app has no procedures: all it does, it is asked for over HTTP.
struct Nothing;

impl Procedures for Nothing {
    fn call(_call: Call) -> Result<Vec<u8>, Failed> {
        Err(Failed::with("no such procedure"))
    }
}

oleaph_procedure::procedures!(Nothing);

#[wstd_axum::http_server]
fn main() -> Router {
    // A page of any origin may use it.
    let script = (
        [
            (header::CONTENT_TYPE, "text/javascript"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        include_str!("../page/picture.js"),
    );
    let signer = (
        [(header::CONTENT_TYPE, "text/javascript")],
        include_str!("../page/signer.js"),
    );
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../page/index.html")) }),
        )
        .route("/picture.js", get(move || async move { script }))
        .route("/signer.js", get(|| async { signer }))
        .route("/picture", get(picture))
        .route("/painters", get(named))
        .route("/strokes", post(strokes))
        .route("/live", post(live))
}
