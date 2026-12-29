//! The bytes between the server and a client.

use std::io::{self, Cursor};
use std::num::NonZeroUsize;

use oleaph_tls::{Spoken, Tls};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::frame::{self, First, Malformed, Message};
use crate::reply::Replies;

/// How much a connection reads at once, at least.
const READ_SIZE: usize = 16_384;

/// How many bytes of messages of a client are held before they are done,
/// about: one that sends more has not waited yet.
const ROOM: usize = 16_777_216;

/// What a message counts as at least, however short it is.
const LEAST_ROOM: usize = 16_384;

/// The first byte of a client that encrypts at once, without asking.
const HANDSHAKE: u8 = 0x16;

/// Bytes both ways.
pub(crate) trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

/// Whether a client said more.
enum More {
    Some,
    /// It left.
    Over,
}

/// What came at once, up to where the client waits.
pub(crate) struct Came {
    pub messages: Vec<Message>,
    /// Whether what follows them is none.
    pub malformed: Option<Malformed>,
}

/// The bytes between the server and a client.
pub(crate) struct Line {
    stream: Box<dyn Duplex>,
    /// What came and is not read yet, up to `taken`.
    arrived: Vec<u8>,
    taken: usize,
}

impl Line {
    pub(crate) fn new(stream: impl Duplex + 'static) -> Self {
        Self {
            stream: Box::new(stream),
            arrived: Vec::new(),
            taken: 0,
        }
    }

    /// Says that nothing here is encrypted, and the client goes on as it is
    /// or leaves.
    pub(crate) async fn stay_plain(&mut self) -> io::Result<()> {
        self.stream.write_all(b"N").await
    }

    /// The same, encrypted by `tls` from here on, as the client asked. That
    /// it said something since fails: whoever is on the way can have put it
    /// there, and it would pass for what was encrypted.
    pub(crate) async fn encrypted(mut self, tls: &Tls) -> io::Result<Self> {
        if !self.rest().is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.stream.write_all(b"S").await?;
        self.stream.flush().await?;
        Ok(Self::new(tls.over(self.stream).await?))
    }

    /// Whether the client encrypts at once, without asking.
    ///
    /// # Errors
    ///
    /// When there is nothing more to read of it.
    pub(crate) async fn is_encrypting(&mut self) -> io::Result<bool> {
        if self.rest().is_empty() {
            let _more = self.more().await?;
        }
        Ok(self.rest().first() == Some(&HANDSHAKE))
    }

    /// The same, encrypted by `tls`, as the client began to. It has to say
    /// what it speaks: a server of something else may be meant.
    pub(crate) async fn encrypting(self, tls: &Tls) -> io::Result<Self> {
        let arrived = self.rest().to_vec();
        let (reads, writes) = tokio::io::split(self.stream);
        let stream = tokio::io::join(Cursor::new(arrived).chain(reads), writes);
        let stream = tls.over(Box::new(stream)).await?;
        if !oleaph_tls::is_agreed(&stream, Spoken::Postgres) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self::new(stream))
    }

    /// Sends `replies`.
    pub(crate) async fn send(&mut self, replies: &mut Replies) -> io::Result<()> {
        self.stream.write_all(&replies.take()).await?;
        self.stream.flush().await
    }

    /// The first message, `None` when the client left without one.
    pub(crate) async fn first(&mut self) -> io::Result<Option<Result<First, Malformed>>> {
        let first = self.next(frame::first).await?;
        Ok(first.map(|first| first.map(|(first, _)| first)))
    }

    /// What the client gives as its password, `None` when it left instead.
    pub(crate) async fn password(&mut self) -> io::Result<Option<Result<String, Malformed>>> {
        let password = self.next(frame::password).await?;
        Ok(password.map(|password| password.map(|(password, _)| password)))
    }

    /// Waits until the client says more, or leaves: whoever stops waiting for
    /// it loses nothing.
    pub(crate) async fn stirs(&mut self) -> io::Result<()> {
        if self.rest().is_empty() {
            let _more = self.more().await?;
        }
        Ok(())
    }

    /// The next messages.
    pub(crate) async fn messages(&mut self) -> io::Result<Came> {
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
            let is_waiting = message.is_waiting();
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
        let message = self.next(frame::message).await?;
        Ok(message.unwrap_or(Ok((Message::Terminate, 0))))
    }

    /// What `read` finds next, and of how many bytes it is, once all of it
    /// came; `None` when the client left before that.
    async fn next<T>(
        &mut self,
        read: fn(&[u8]) -> frame::Read<T>,
    ) -> io::Result<Option<Result<(T, usize), Malformed>>> {
        loop {
            match read(self.rest()) {
                Ok(Some((found, length))) => {
                    self.taken = self.taken.saturating_add(length);
                    return Ok(Some(Ok((found, length))));
                }
                Ok(None) => match self.more().await? {
                    More::Some => {}
                    More::Over => return Ok(None),
                },
                Err(malformed) => return Ok(Some(Err(malformed))),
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
