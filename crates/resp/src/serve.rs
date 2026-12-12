//! The server: it takes clients over TCP and answers each on its own
//! task, every request in the order it came. A client may send many
//! requests before it reads a reply; the server runs those that arrived,
//! then sends their replies together. A client that listens on channels
//! is sent what it hears as it hears it, between replies.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::connection::{After, Connection, Databases, Server};
use crate::frame::{self, Malformed, Parsed, Request};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How long the server waits after it fails to take a client, as when it
/// has no file descriptors left, before it tries again.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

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
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_PAUSE).await;
            continue;
        };
        last = last.wrapping_add(1);
        let id = last;
        let databases = Arc::clone(&databases);
        let server = Arc::clone(&server);
        drop(tokio::spawn(async move {
            // A client that goes away is no fault of the server's.
            let _gone: io::Result<()> = answer(stream, &databases, &server, id).await;
        }));
    }
}

/// Answers the client on `stream`, connection `id`, until it closes.
async fn answer<K: Keyspace>(
    mut stream: TcpStream,
    databases: &Databases<K>,
    server: &Server,
    id: u64,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut connection = databases.connect(server, id);
    let mut arrived: Vec<u8> = Vec::new();
    let mut read = [0_u8; READ_SIZE];
    let mut replies = Vec::new();
    loop {
        let (taken, after) = run(&mut connection, &arrived, &mut replies).await;
        drop(arrived.drain(..taken));
        stream.write_all(&replies).await?;
        replies.clear();
        if after == After::Close {
            return Ok(());
        }
        let length = loop {
            tokio::select! {
                length = stream.read(&mut read) => break length?,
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
        arrived.extend_from_slice(bytes);
    }
}

/// Runs each whole request at the start of `arrived` on `connection`,
/// those that touch keys together as [`Connection::run_all`] runs them,
/// appending their replies to `replies`: how many bytes they took, and
/// whether the connection goes on.
async fn run<K: Keyspace>(
    connection: &mut Connection<'_, K>,
    arrived: &[u8],
    replies: &mut Vec<u8>,
) -> (usize, After) {
    let (taken, requests, malformed) = requests(arrived);
    let ends: Vec<usize> = requests.iter().map(|(_, end)| *end).collect();
    let commands = requests
        .into_iter()
        .map(|(request, _)| crate::read(request))
        .collect();
    let ran = connection.run_all(commands).await;
    let count = ran.len();
    for (reply, after) in ran {
        reply.encode(connection.protocol(), replies);
        if after == After::Close {
            // What came after the request that closed it is left.
            let end = count.checked_sub(1).and_then(|last| ends.get(last));
            return (end.copied().unwrap_or(taken), after);
        }
    }
    malformed.map_or((taken, After::Open), |malformed| {
        Reply::from(Refusal::from(malformed)).encode(connection.protocol(), replies);
        (taken, After::Close)
    })
}

/// The whole requests at the start of `arrived`, up to a malformed one if
/// any: how many bytes they took, the requests each with where it ends,
/// and what was malformed.
fn requests(arrived: &[u8]) -> (usize, Vec<(Request, usize)>, Option<Malformed>) {
    let mut taken = 0_usize;
    let mut requests = Vec::new();
    // Each request takes at least a byte, so the loop ends by its count.
    for _ in 0..=arrived.len() {
        let rest = arrived.get(taken..).unwrap_or_default();
        match frame::parse(rest) {
            Ok(Parsed::Request(request, length)) => {
                taken = taken.saturating_add(length);
                if !request.args().is_empty() {
                    requests.push((request, taken));
                }
            }
            Ok(Parsed::Partial) => return (taken, requests, None),
            Err(malformed) => return (taken, requests, Some(malformed)),
        }
    }
    (taken, requests, None)
}

#[cfg(test)]
mod tests;
