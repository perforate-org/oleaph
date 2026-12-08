//! The server: it takes clients over TCP and answers each on its own
//! task, every request in the order it came. A client may send many
//! requests before it reads a reply; the server runs those that arrived,
//! then sends their replies together.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::connection::{After, Connection, Cursors};
use crate::frame::{self, Parsed};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How long the server waits after it fails to take a client, as when it
/// has no file descriptors left, before it tries again.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// How much a connection reads at once, at most.
const READ_SIZE: usize = 16 << 10;

/// Answers each client that connects to `listener` with the keys of
/// `keyspace`, until the task that runs it is dropped.
pub async fn serve<K: Keyspace + Send + 'static>(listener: TcpListener, keyspace: Arc<K>) {
    let cursors = Arc::new(Cursors::default());
    let mut last = 0_u64;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_PAUSE).await;
            continue;
        };
        last = last.wrapping_add(1);
        let id = last;
        let keyspace = Arc::clone(&keyspace);
        let cursors = Arc::clone(&cursors);
        drop(tokio::spawn(async move {
            // A client that goes away is no fault of the server's.
            let _gone: io::Result<()> = answer(stream, &*keyspace, &cursors, id).await;
        }));
    }
}

/// Answers the client on `stream`, connection `id`, until it closes.
async fn answer<K: Keyspace>(
    mut stream: TcpStream,
    keyspace: &K,
    cursors: &Cursors,
    id: u64,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut connection = Connection::new(keyspace, cursors, id);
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
        let length = stream.read(&mut read).await?;
        let Some(bytes) = read.get(..length).filter(|bytes| !bytes.is_empty()) else {
            return Ok(());
        };
        arrived.extend_from_slice(bytes);
    }
}

/// Runs each whole request at the start of `arrived` on `connection`,
/// appending their replies to `replies`: how many bytes they took, and
/// whether the connection goes on.
async fn run<K: Keyspace>(
    connection: &mut Connection<'_, K>,
    arrived: &[u8],
    replies: &mut Vec<u8>,
) -> (usize, After) {
    let mut taken = 0_usize;
    // Each request takes at least a byte, so the loop ends by its count.
    for _ in 0..=arrived.len() {
        let rest = arrived.get(taken..).unwrap_or_default();
        let (request, length) = match frame::parse(rest) {
            Ok(Parsed::Request(request, length)) => (request, length),
            Ok(Parsed::Partial) => return (taken, After::Open),
            Err(malformed) => {
                Reply::from(Refusal::from(malformed)).encode(connection.protocol(), replies);
                return (taken, After::Close);
            }
        };
        taken = taken.saturating_add(length);
        if request.args().is_empty() {
            continue;
        }
        let (reply, after) = match crate::read(request) {
            Ok(command) => connection.run(command).await,
            Err(refusal) => (Reply::from(refusal), After::Open),
        };
        reply.encode(connection.protocol(), replies);
        if after == After::Close {
            return (taken, after);
        }
    }
    (taken, After::Open)
}

#[cfg(test)]
mod tests;
