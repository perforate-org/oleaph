//! The server: it takes clients over TCP and answers each on its own
//! task, every request in the order it came. A client may send many
//! requests before it reads a reply; the server runs those that arrived,
//! then sends their replies together. A client that listens on channels
//! is sent what it hears as it hears it, between replies.

use std::io;
use std::sync::Arc;

use oleaph_doors::{Door, Guest, Load, Patience};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep_until};

use crate::connection::{After, Connection, Databases, Server};
use crate::frame::{Malformed, Reader, Request};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How much a connection reads at once, at most.
const READ_SIZE: usize = 16 << 10;

/// Answers each client that connects to `listener` with the keys of
/// `databases`, as a connection of `server`, until the task that runs it
/// is dropped.
pub async fn serve<K: Keyspace + Send + 'static>(
    listener: TcpListener,
    databases: Arc<Databases<K>>,
    server: Arc<Server>,
) {
    let mut last = 0_u64;
    let door = Door::new(listener);
    loop {
        let stream = door.next().await;
        last = last.wrapping_add(1);
        let id = last;
        let databases = Arc::clone(&databases);
        let server = Arc::clone(&server);
        drop(tokio::spawn(async move {
            // A client that goes away is no fault of the server's.
            let load = Load::from(stream.network());
            let _gone: io::Result<()> = answer((stream, load), &databases, &server, id).await;
        }));
    }
}

/// Answers the client on `stream`, connection `id`, until it closes, while
/// `load` counts what it sent that is not answered.
async fn answer<K: Keyspace>(
    (mut stream, mut load): (Guest, Load),
    databases: &Databases<K>,
    server: &Server,
    id: u64,
) -> io::Result<()> {
    let mut connection = databases.connect(server, id);
    let mut arrived = Reader::default();
    let mut read = [0_u8; READ_SIZE];
    let mut replies = Vec::new();
    let mut patience = Patience::default();
    loop {
        let mut after = run(&mut connection, &mut arrived, &mut replies).await;
        // Whole requests count until they are answered. Between requests a
        // client may say nothing for as long as it likes.
        if !arrived.is_amid() {
            patience = Patience::default();
        }
        if load.hold(arrived.held()).is_err() {
            Reply::from(Refusal::Crowded).encode(connection.protocol(), &mut replies);
            after = After::Close;
        }
        stream.write_all(&replies).await?;
        replies.clear();
        if after == After::Close {
            // It may still be sending, which nothing holds any more.
            drop((connection, arrived, load));
            return stream.shutdown().await;
        }
        let since = Instant::now();
        let over = since.checked_add(patience.left()).unwrap_or(since);
        let length = loop {
            tokio::select! {
                length = stream.read(&mut read) => break length?,
                () = sleep_until(over), if arrived.is_amid() => return Ok(()),
                heard = connection.heard(&mut replies) => {
                    stream.write_all(&replies).await?;
                    replies.clear();
                    if heard == After::Close {
                        return Ok(());
                    }
                }
            }
        };
        let Some(bytes) = read.get(..length).filter(|bytes| !bytes.is_empty()) else {
            return Ok(());
        };
        patience = patience.after(since.elapsed(), length);
        arrived.push(bytes);
    }
}

/// Runs each whole request that `arrived` on `connection`, those that touch
/// keys together as [`Connection::run_all`] runs them, appending their
/// replies to `replies`: whether the connection goes on.
async fn run<K: Keyspace>(
    connection: &mut Connection<'_, K>,
    arrived: &mut Reader,
    replies: &mut Vec<u8>,
) -> After {
    let (requests, malformed) = requests(arrived);
    let commands = requests.into_iter().map(crate::read).collect();
    for (reply, after) in connection.run_all(commands).await {
        reply.encode(connection.protocol(), replies);
        if after == After::Close {
            return after;
        }
    }
    malformed.map_or(After::Open, |malformed| {
        Reply::from(Refusal::from(malformed)).encode(connection.protocol(), replies);
        After::Close
    })
}

/// The whole requests that `arrived`, up to a malformed one if any, and
/// what was malformed.
fn requests(arrived: &mut Reader) -> (Vec<Request>, Option<Malformed>) {
    let mut requests = Vec::new();
    // Each request takes at least a byte, so the loop ends by its count.
    for _ in 0..=arrived.unread() {
        match arrived.read() {
            Ok(Some(request)) if request.args().is_empty() => {}
            Ok(Some(request)) => requests.push(request),
            Ok(None) => return (requests, None),
            Err(malformed) => return (requests, Some(malformed)),
        }
    }
    (requests, None)
}

#[cfg(test)]
mod tests;
