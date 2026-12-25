//! The server: it takes clients over TCP and answers each on its own task.
//!
//! A client may send many messages before it reads a reply. They are done
//! once it waits, as it says itself, and all that is said of them goes out
//! together: a statement and the values of its parameters are one trip
//! between the client and here.

use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Shards;
use oleaph_query::Known;
use oleaph_shard::NamespaceId;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::cancel::Running;
use crate::connection::{After, Connection};
use crate::frame::{self, First, Key, Malformed, Message};
use crate::refusal::{Refusal, State};
use crate::reply::Replies;
use crate::startup::Startup;

/// How long the server waits after it fails to take a client, as when it
/// has no file descriptors left, before it tries again.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// How much a connection reads at once, at least.
const READ_SIZE: usize = 16_384;

/// How many bytes of messages of a client are held before they are done,
/// about: one that sends more has not waited yet.
const ROOM: usize = 16_777_216;

/// What a message counts as at least, however short it is.
const LEAST_ROOM: usize = 16_384;

/// The namespaces that a server's clients reach, each a database to them.
pub trait Databases: Send + Sync + 'static {
    /// What holds them.
    type Shards: Shards + Send + 'static;

    /// The shards that hold them.
    fn shards(&self) -> &Self::Shards;

    /// The catalogs that their queries have read.
    fn known(&self) -> &Arc<Known>;

    /// The namespace that is called `name`, if there is one.
    fn namespace(&self, name: &str) -> impl Future<Output = Option<NamespaceId>> + Send;
}

/// Answers each client that connects to `listener` with what `databases`
/// hold, until the task that runs it is dropped.
///
/// Whoever connects is let in, and nothing that is said is encrypted: it is
/// for a network that only those reach who may ask.
pub async fn serve<D: Databases>(listener: TcpListener, databases: Arc<D>) {
    let running = Arc::default();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_PAUSE).await;
            continue;
        };
        let databases = Arc::clone(&databases);
        let running = Arc::clone(&running);
        drop(tokio::spawn(async move {
            // A client that goes away is no fault of the server's.
            let _gone: io::Result<()> = async {
                stream.set_nodelay(true)?;
                answer(stream, &*databases, &running).await
            }
            .await;
        }));
    }
}

/// Answers the client on `stream` until it leaves.
async fn answer<D: Databases>(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    databases: &D,
    running: &Arc<Running>,
) -> io::Result<()> {
    let mut line = Line::new(stream);
    let mut replies = Replies::default();
    let (minor, startup) = loop {
        match line.first().await? {
            None => return Ok(()),
            Some(Ok(First::Encrypt)) => line.stay_plain().await?,
            Some(Ok(First::Cancel(key))) => {
                running.stop(key);
                return Ok(());
            }
            Some(Ok(First::Start { minor, settings })) => break (minor, Startup::of(settings)),
            Some(Err(Malformed)) => {
                let said = "version 3 of the protocol is spoken here";
                replies.refused(&Refusal::new(State::Protocol, said).fatal());
                return line.send(&mut replies).await;
            }
        }
    };
    if minor > 0 || !startup.unknown.is_empty() {
        replies.negotiate(0, &startup.unknown);
    }
    let database = &startup.database;
    let Some(namespace) = databases.namespace(database).await else {
        let said = format!("database \"{database}\" does not exist: a namespace is one");
        replies.refused(&Refusal::new(State::NoDatabase, said).fatal());
        return line.send(&mut replies).await;
    };
    let asked = (databases.shards(), Arc::clone(databases.known()));
    let entry = running.enter(Key {
        process: getrandom::u32().map_err(io::Error::other)?,
        secret: getrandom::u32().map_err(io::Error::other)?,
    });
    let mut connection = Connection::new(asked, (namespace, &startup), entry);
    connection.welcome(startup.set, &mut replies);
    line.send(&mut replies).await?;
    loop {
        let Came {
            messages,
            malformed,
        } = line.messages().await?;
        match (connection.heed(messages, &mut replies).await, malformed) {
            (After::Open, None) => line.send(&mut replies).await?,
            (After::Open, Some(Malformed)) => {
                let said = "the message is malformed";
                replies.refused(&Refusal::new(State::Protocol, said).fatal());
                return line.send(&mut replies).await;
            }
            (After::Close, _) => return line.send(&mut replies).await,
        }
    }
}

/// Whether a client said more.
enum More {
    Some,
    /// It left.
    Over,
}

/// What came at once, up to where the client waits.
struct Came {
    messages: Vec<Message>,
    /// Whether what follows them is none.
    malformed: Option<Malformed>,
}

/// The bytes between the server and a client.
struct Line<T> {
    stream: T,
    /// What came and is not read yet, up to `taken`.
    arrived: Vec<u8>,
    taken: usize,
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Line<T> {
    const fn new(stream: T) -> Self {
        Self {
            stream,
            arrived: Vec::new(),
            taken: 0,
        }
    }

    /// Says that nothing here is encrypted, and the client goes on as it is
    /// or leaves.
    async fn stay_plain(&mut self) -> io::Result<()> {
        self.stream.write_all(b"N").await
    }

    /// Sends `replies`.
    async fn send(&mut self, replies: &mut Replies) -> io::Result<()> {
        self.stream.write_all(&replies.take()).await?;
        self.stream.flush().await
    }

    /// The first message, `None` when the client left without one.
    async fn first(&mut self) -> io::Result<Option<Result<First, Malformed>>> {
        loop {
            match frame::first(self.rest()) {
                Ok(Some((first, length))) => {
                    self.taken = self.taken.saturating_add(length);
                    return Ok(Some(Ok(first)));
                }
                Ok(None) => match self.more().await? {
                    More::Some => {}
                    More::Over => return Ok(None),
                },
                Err(malformed) => return Ok(Some(Err(malformed))),
            }
        }
    }

    /// The next messages.
    async fn messages(&mut self) -> io::Result<Came> {
        let mut messages = Vec::new();
        let mut room = Some(ROOM);
        while let Some(left) = room {
            let (message, length) = match self.message().await? {
                Ok(next) => next,
                Err(malformed) => {
                    return Ok(Came {
                        messages,
                        malformed: Some(malformed),
                    });
                }
            };
            room = left.checked_sub(length.max(LEAST_ROOM));
            let is_waiting = message.is_end() || message == Message::Flush;
            messages.push(message);
            if is_waiting {
                break;
            }
        }
        Ok(Came {
            messages,
            malformed: None,
        })
    }

    /// The next message, and of how many bytes it is. That the client left is
    /// one too.
    async fn message(&mut self) -> io::Result<Result<(Message, usize), Malformed>> {
        loop {
            match frame::message(self.rest()) {
                Ok(Some((message, length))) => {
                    self.taken = self.taken.saturating_add(length);
                    return Ok(Ok((message, length)));
                }
                Ok(None) => match self.more().await? {
                    More::Some => {}
                    More::Over => return Ok(Ok((Message::Terminate, 0))),
                },
                Err(malformed) => return Ok(Err(malformed)),
            }
        }
    }

    fn rest(&self) -> &[u8] {
        self.arrived.get(self.taken..).unwrap_or_default()
    }

    /// Reads what comes next.
    async fn more(&mut self) -> io::Result<More> {
        drop(self.arrived.drain(..self.taken.min(self.arrived.len())));
        self.taken = 0;
        self.arrived.reserve(READ_SIZE);
        let read = self.stream.read_buf(&mut self.arrived).await?;
        Ok(NonZeroUsize::new(read).map_or(More::Over, |_| More::Some))
    }
}

#[cfg(test)]
mod tests;
