//! The server: it takes clients over TCP and answers each on its own
//! task, every request in the order it came. A client may send many
//! requests before it reads a reply; the server runs those that arrived,
//! then sends their replies together. A client that listens on channels
//! is sent what it hears as it hears it, between replies.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_doors::{Door, Guest, Load, Network, Patience};
use oleaph_statements::{Ended, Times};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep_until, timeout};

mod guard;

pub use self::guard::Guard;
use self::guard::Over;
use crate::connection::{After, Answered, Asked, Connection, Databases, Guests, Server, Standing};
use crate::frame::{Malformed, Reader, Request};
use crate::grammar::named;
use crate::keyspace::{Keyspace, Telling};
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply, Writing};

/// How much a connection reads at once, at most.
const READ_SIZE: usize = 16 << 10;

/// How much of its replies are written at once, about.
const PIECE: usize = 65_536;

/// How long a client has to show who it is: those who did not yet would take
/// the room of others.
const INTRODUCING: Duration = Duration::from_secs(60);

/// How much of a request a client may send that is yet to show who it is: more
/// than any pass takes.
const INTRODUCTION: usize = 32 << 10;

/// Answers each client that connects to `listener` and that `guard` lets in
/// with the keys of `databases`, as a connection of `server`, until the task
/// that runs it is dropped.
pub async fn serve<K: Keyspace + Send + 'static>(
    listener: TcpListener,
    databases: Arc<Databases<K>>,
    (server, guard): (Arc<Server>, Guard),
) {
    let mut last = 0_u64;
    let guard = Arc::new(guard);
    let door = Door::new(listener);
    loop {
        let stream = door.next().await;
        last = last.wrapping_add(1);
        let id = last;
        let databases = Arc::clone(&databases);
        let server = Arc::clone(&server);
        let guard = Arc::clone(&guard);
        drop(tokio::spawn(async move {
            let from = Origin {
                network: stream.network(),
                load: Load::from(stream.network()),
                id,
            };
            // A client that goes away is no fault of the server's.
            let _gone: io::Result<()> = meet((stream, from), &databases, (&server, &guard)).await;
        }));
    }
}

/// Where a connection comes from.
#[derive(Debug)]
struct Origin {
    network: Option<Network>,
    /// Counts what it sent that is not answered.
    load: Load,
    /// Its number.
    id: u64,
}

/// Answers the client on `stream`, over what `guard` says.
async fn meet<K: Keyspace>(
    (mut stream, from): (Guest, Origin),
    databases: &Databases<K>,
    (server, guard): (&Server, &Guard),
) -> io::Result<()> {
    let guests = guard.guests();
    match guard.over(&stream).await? {
        Over::Plain => answer((stream, from), databases, (server, guests)).await,
        Over::Tls(tls) => {
            let stream = timeout(INTRODUCING, tls.over(stream)).await??;
            answer((stream, from), databases, (server, guests)).await
        }
        Over::Nothing => {
            let mut refused = Vec::new();
            Reply::from(Refusal::Unencrypted).encode(Protocol::Resp2, &mut refused);
            stream.write_all(&refused).await?;
            stream.shutdown().await
        }
    }
}

/// Answers the client on `stream` that comes `from` there until it closes, as
/// one of `guests`.
async fn answer<K: Keyspace>(
    (mut stream, from): (impl AsyncRead + AsyncWrite + Unpin, Origin),
    databases: &Databases<K>,
    (server, guests): (&Server, &Guests),
) -> io::Result<()> {
    let Origin {
        network,
        mut load,
        id,
    } = from;
    let connection = databases.connect(server, id).counted_by(&load);
    let mut connection = connection.standing(Standing::of(guests, network));
    let mut introduced = Instant::now();
    let mut arrived = Reader::default();
    let mut read = [0_u8; READ_SIZE];
    let mut heard = Vec::new();
    let mut patience = Patience::default();
    loop {
        if !connection.is_awaited() {
            introduced = Instant::now();
        }
        let ran = run(&mut connection, &mut arrived, &mut stream, &mut patience).await?;
        // Whole requests count until they are answered.
        let sent = arrived.held();
        let is_long = connection.is_awaited() && sent > INTRODUCTION;
        let after = if is_long || load.hold(sent).is_err() {
            let mut refused = Vec::new();
            let why = if is_long {
                Refusal::Unauthenticated
            } else {
                Refusal::Crowded
            };
            Reply::from(why).encode(connection.protocol(), &mut refused);
            stream.write_all(&refused).await?;
            After::Close
        } else {
            ran
        };
        if after == After::Close {
            // It may still be sending, which nothing holds any more.
            drop((connection, arrived, load));
            return stream.shutdown().await;
        }
        let since = Instant::now();
        let over = since.checked_add(patience.left()).unwrap_or(since);
        let late = introduced.checked_add(INTRODUCING).unwrap_or(introduced);
        let length = loop {
            tokio::select! {
                length = stream.read(&mut read) => break length?,
                () = sleep_until(over), if arrived.is_amid() => return Ok(()),
                () = sleep_until(late), if connection.is_awaited() => return Ok(()),
                goes_on = connection.heard(&mut heard) => {
                    stream.write_all(&heard).await?;
                    stream.flush().await?;
                    heard.clear();
                    if goes_on == After::Close {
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
/// keys together as [`Connection::run_all`] runs them, and sends their
/// replies to `stream`: whether the connection goes on.
///
/// Replies are sent as soon as they are enough, and what they held is then
/// let go: what many requests read together need not fit in memory.
async fn run<K: Keyspace>(
    connection: &mut Connection<'_, K>,
    arrived: &mut Reader,
    stream: &mut (impl AsyncWrite + Unpin),
    patience: &mut Patience,
) -> io::Result<After> {
    let (requests, malformed) = requests(arrived);
    // Between requests a client may say nothing for as long as it likes, and
    // one that is slow has as long for the next as it had for the last.
    if !requests.is_empty() || !arrived.is_amid() {
        *patience = Patience::default();
    }
    let mut after = After::Open;
    let mut out = Vec::new();
    let mut names = Vec::with_capacity(requests.len());
    let mut commands = Vec::with_capacity(requests.len());
    for request in requests {
        let said =
            (connection.keyspace().telling() == Telling::Values).then(|| request.to_string());
        let (name, command) = named(request);
        let said = said.filter(|_| !name.is_some_and(|name| SECRET.contains(&name)));
        names.push((name, said));
        commands.push(command);
    }
    let mut names = names.into_iter();
    let mut asked = Asked::new(commands);
    loop {
        let keys = connection.keyspace();
        let began = Instant::now();
        let answered = connection.answer(&mut asked).await;
        let took = began.elapsed();
        if answered.is_empty() {
            break;
        }
        let replies = answered.iter().map(Answered::reply);
        count(keys, replies.zip(names.by_ref()), took);
        // What a reply holds counts until it is sent.
        let mut held = Vec::new();
        for one in answered {
            let (reply, goes_on, load) = one.into_parts();
            after = goes_on;
            let mut writing = Writing::new(reply, connection.protocol());
            while writing.write(PIECE, &mut out).is_continue() {
                stream.write_all(&out).await?;
                out.clear();
                held.clear();
            }
            held.push(load);
        }
        stream.write_all(&out).await?;
        drop(held);
        out.clear();
        // One long value may have made it large.
        out.shrink_to(PIECE);
    }
    if after == After::Open
        && let Some(malformed) = malformed
    {
        Reply::from(Refusal::from(malformed)).encode(connection.protocol(), &mut out);
        stream.write_all(&out).await?;
        after = After::Close;
    }
    // What is encrypted may wait to go out with more.
    stream.flush().await?;
    Ok(after)
}

/// The commands that wait for others to write: how long they took tells
/// nothing of what they cost.
const WAITING: [&str; 4] = ["blpop", "brpop", "blmove", "brpoplpush"];

/// The name of a command, if there is such a one, and how it was said, if that
/// is to be told.
type Named = (Option<&'static str>, Option<String>);

/// The commands that a password comes with.
const SECRET: [&str; 2] = ["auth", "hello"];

/// Counts the commands that `ran` on `keys` together, by their names, for
/// `took` in all: each took an even share of it.
fn count<'ran, K: Keyspace>(
    keys: &K,
    ran: impl ExactSizeIterator<Item = (&'ran Reply, Named)>,
    took: Duration,
) {
    let share = u32::try_from(ran.len())
        .ok()
        .and_then(|all| took.checked_div(all));
    let share = share.unwrap_or_default();
    // A pipeline has few that differ.
    let mut counted: Vec<(&'static str, Times)> = Vec::new();
    for (reply, (name, said)) in ran {
        let Some(name) = name else { continue };
        let ended = if let Reply::Refused(refusal) = reply {
            refusal.ended()
        } else {
            Ended::Answered(0)
        };
        if let Some((_, times)) = counted.iter_mut().find(|(known, _)| *known == name) {
            times.add_said(ended, said);
        } else {
            let each = if WAITING.contains(&name) {
                Duration::ZERO
            } else {
                share
            };
            let mut times = Times::none(each);
            times.add_said(ended, said);
            counted.push((name, times));
        }
    }
    for (name, times) in counted {
        keys.ran(name, &times);
    }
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
