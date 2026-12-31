//! Answers that follow the data: a client says once what it asks for, and is
//! sent the answer again whenever it is another ([`oleaph_live`]).
//!
//! The path [`LIVE`] is the server's own at every origin. A `GET` there that
//! opens a `WebSocket` takes one JSON object a message:
//!
//! ```text
//! {"follow": "<name>", "path": "/rooms/7/messages"}
//! {"follow": "<name>", "method": "POST", "path": "/shop/_gql", "body": "{\"query\": …}"}
//! {"leave": "<name>"}
//! ```
//!
//! What is followed is the request itself, of a `GET` unless it says another
//! `method`, as if it came to the same host with the headers of the one that
//! opened the connection and the `headers` it has besides
//! ([`asks::TAKEN`]). It has to be one that only reads: a `GET` or `QUERY` of
//! an app, or a `POST` of a query to `_gql` or `_sql`. One that its caller
//! signed is followed until the signature expires, unless it is sent again
//! with a new one before.
//!
//! The server sends one JSON object a message too:
//!
//! ```text
//! {"name": "<name>", "status": 200, "headers": {"content-type": …}, "body": "…"}
//! {"moment": 1798761600000}
//! {"ended": "<name>", "status": 401, "why": "…"}
//! {}
//! ```
//!
//! The first is an answer, whose `body` is `base64` when it is no text. It is
//! to be shown once a `moment` comes: then all answers the client has, those
//! it was sent before too, stand at that moment, in milliseconds since the
//! Unix epoch. While they stay the same, a `moment` comes every few seconds.
//! `{}` comes when none does for as long: the server is there, and does not
//! know whether they still stand. `ended` says that a name is followed no
//! longer, or never was, for what the request itself would be answered.
//!
//! Without a `WebSocket`, a `GET` of `/_live?path=<path>`, with as many
//! `path`s as it follows, each of which is its own name, or a `POST` whose
//! body has a message to follow a line, is answered with the same as
//! server-sent events.

mod asks;
mod following;
mod reader;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _, stream};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Bytes, Frame};
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue, ORIGIN};
use hyper::http::request::Parts;
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Response, Uri};
use oleaph_edge::{Arriving, Asker};
use oleaph_storage::Bodies;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

pub use self::reader::Live;

use self::asks::Said;
use self::following::Following;
use super::{Upgrading, socket, switching};
use crate::answer::Answer;
use crate::asked::Domains;
use crate::asked::rates::Rates;
use crate::{Apps, MOST_MESSAGE};

/// The path at which a client follows answers, at every origin.
const LIVE: &str = "/_live";

/// How long a client has to take what it is sent.
const TO_TAKE: Duration = Duration::from_secs(60);

/// Server-sent events, or the answer that says why there are none.
type Told = UnsyncBoxBody<Bytes, Infallible>;

/// Whether a request to `uri` is one to follow answers.
pub(crate) fn is_live(uri: &Uri) -> bool {
    uri.path() == LIVE
}

/// The answer to the request of `parts` with the body `arriving`, one to
/// follow what `live` keeps up to date of `apps`, each question of which is
/// counted by `rates`.
pub(crate) async fn answer<A: Apps>(
    (apps, live): (Arc<A>, &Live),
    (rates, domains): (Arc<Rates>, Arc<Domains>),
    (mut parts, arriving): (Parts, Arriving),
) -> Response<Told> {
    if let Some(answer) = domains.come(&apps, &mut parts).await {
        return whole(answer);
    }
    apart(&mut parts);
    let whom = Asker::of(&parts.extensions);
    let upgrade = parts.extensions.remove::<OnUpgrade>();
    let upgrading = Upgrading::of(&parts.method, &parts.headers);
    let query = parts.uri.query().unwrap_or_default().to_owned();
    let method = parts.method.clone();
    asks::bare(&mut parts.headers);
    let following = Following::new((apps, live), rates, (parts.headers, whom));
    if let (Some(upgrading), Some(upgrade)) = (upgrading, upgrade) {
        drop(tokio::spawn(async move {
            if let Ok(upgraded) = upgrade.await {
                talk(socket(upgraded, MOST_MESSAGE).await, following).await;
            }
        }));
        return switching(upgrading.into_accept()).map(BodyExt::boxed_unsync);
    }
    let said = if method == Method::GET {
        Said::of_query(&query)
    } else if method == Method::POST {
        match arriving.whole(Bodies::DEFAULT.request()).await {
            Ok((body, _load)) => Said::of_lines(&body),
            Err(unread) => return whole(Answer::unread(unread)),
        }
    } else {
        return whole(Answer::unasked(oleaph_web::Unasked::Method));
    };
    match said {
        Some(said) => events(following, said).await,
        None => whole(Answer::unasked(oleaph_web::Unasked::Malformed)),
    }
}

/// `answer`, all of whose body is there.
fn whole(answer: Answer) -> Response<Told> {
    answer.into_response().map(BodyExt::boxed_unsync)
}

/// Takes from the request of `parts` who asks, if it comes from the page of
/// another origin: a browser lets any page open a `WebSocket` and read what
/// comes over it, and sends the cookies of whoever looks at the page along.
fn apart(parts: &mut Parts) {
    let Some(origin) = parts.headers.get(ORIGIN) else {
        return;
    };
    let origin = origin.to_str().unwrap_or_default().split_once("://");
    let named = [hyper::header::HOST, crate::asked::FORWARDED];
    let named = named.iter().filter_map(|name| parts.headers.get(name));
    let mut named = named.filter_map(|host| host.to_str().ok());
    let is_same = origin.is_some_and(|(_scheme, from)| named.any(|host| host == from));
    if !is_same {
        asks::unknown(&mut parts.headers);
    }
}

/// What is told of `said` and of what `following` follows from then on, as
/// server-sent events.
async fn events<A: Apps>(mut following: Following<A>, said: Vec<Said>) -> Response<Told> {
    let mut first = Vec::new();
    for one in said {
        first.extend(following.take(one).await);
    }
    let sent = stream::unfold((following, Some(first)), |(mut following, first)| async {
        let lines = match first {
            Some(first) => first,
            None if following.is_empty() => return None,
            None => following.next().await,
        };
        let lines = lines.iter().flat_map(|line| ["data: ", line, "\n\n"]);
        let lines: String = lines.collect();
        let frame = Ok(Frame::data(Bytes::from(lines)));
        Some((frame, (following, None)))
    });
    let mut response = Response::new(StreamBody::new(sent).boxed_unsync());
    response.headers_mut().extend([
        (CONTENT_TYPE, HeaderValue::from_static("text/event-stream")),
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ]);
    response
}

/// Has `following` follow what the client of `socket` says, and tells it,
/// until either is gone.
async fn talk<S, A: Apps>(
    mut socket: tokio_tungstenite::WebSocketStream<S>,
    mut following: Following<A>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let lines = tokio::select! {
            received = socket.next() => match received {
                Some(Ok(Message::Text(said))) => match Said::read(&said) {
                    Some(said) => following.take(said).await,
                    None => return refuse(&mut socket).await,
                },
                Some(Ok(Message::Binary(_))) => return refuse(&mut socket).await,
                // The socket answers these itself.
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Close(_))) => {
                    let _flushed = socket.flush().await;
                    return;
                }
                Some(Err(_)) | None => return,
            },
            lines = following.next() => lines,
        };
        let told = lines.into_iter().map(|line| Ok(Message::Text(line.into())));
        let mut told = stream::iter(told);
        let sent = socket.send_all(&mut told);
        if !matches!(tokio::time::timeout(TO_TAKE, sent).await, Ok(Ok(()))) {
            return;
        }
    }
}

/// Closes `socket`, whose client said what is no message.
async fn refuse<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let frame = CloseFrame {
        code: CloseCode::Policy,
        reason: "a message is {\"follow\": …, \"path\": …} or {\"leave\": …}".into(),
    };
    let _closed = socket.close(Some(frame)).await;
}
