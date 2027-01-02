//! The bytes between the server and a client.

use std::future::pending;
use std::io::{self, Cursor};
use std::num::NonZeroUsize;

use oleaph_doors::{Amid, Load};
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

/// What a client may have here without its being counted: enough for short
/// statements where there is no room for more.
const FREE: usize = 32_768;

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
    /// There is no room for what it says.
    Crowded,
}

/// Why nothing more is read of a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Broken {
    /// What it sent is no message.
    Malformed,
    /// There is no room for what it sent.
    Crowded,
}

impl From<Malformed> for Broken {
    fn from(Malformed: Malformed) -> Self {
        Self::Malformed
    }
}

/// What came at once, up to where the client waits.
pub(crate) struct Came {
    pub messages: Vec<Message>,
    /// Why nothing follows them, if nothing does.
    pub broken: Option<Broken>,
}

/// The bytes between the server and a client.
pub(crate) struct Line {
    stream: Box<dyn Duplex>,
    /// What came and is not read yet, up to `taken`.
    arrived: Vec<u8>,
    taken: usize,
    /// How many bytes the messages take that were read last.
    given: usize,
    /// Counts what came, and those messages, for the client.
    load: Load,
    /// What is told when a part of a message came.
    amid: Amid,
    /// How many messages came whole.
    whole: u64,
}

impl Line {
    /// The one over `stream`, whose client `load` counts for and `amid` waits
    /// for.
    pub(crate) fn new(stream: impl Duplex + 'static, (load, amid): (Load, Amid)) -> Self {
        Self {
            stream: Box::new(stream),
            arrived: Vec::new(),
            taken: 0,
            given: 0,
            load,
            amid,
            whole: 0,
        }
    }

    /// The same over `stream`, of which nothing came yet.
    fn over(self, stream: impl Duplex + 'static) -> Self {
        Self::new(stream, (self.load, self.amid))
    }

    /// It, to be read from alone, and what tells its client the replies from
    /// here on.
    pub(crate) fn parted(mut self) -> (Self, Replies) {
        let (reads, writes) = tokio::io::split(self.stream);
        self.stream = Box::new(tokio::io::join(reads, tokio::io::sink()));
        (self, Replies::to(writes))
    }

    /// Nothing yet, counted for the same client.
    pub(crate) fn load(&self) -> Load {
        self.load.another()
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
        let stream = std::mem::replace(&mut self.stream, Box::new(tokio::io::empty()));
        let stream = tls.over(stream).await?;
        Ok(self.over(stream))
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
    pub(crate) async fn encrypting(mut self, tls: &Tls) -> io::Result<Self> {
        let arrived = self.rest().to_vec();
        let (reads, writes) = tokio::io::split(std::mem::replace(
            &mut self.stream,
            Box::new(tokio::io::empty()),
        ));
        let stream = tokio::io::join(Cursor::new(arrived).chain(reads), writes);
        let stream = tls.over(Box::new(stream)).await?;
        if !oleaph_tls::is_agreed(&stream, Spoken::Postgres) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(self.over(stream))
    }

    /// Sends `replies`.
    pub(crate) async fn send(&mut self, replies: &mut Replies) -> io::Result<()> {
        self.stream.write_all(&replies.take()).await?;
        self.stream.flush().await
    }

    /// The first message, `None` when the client left without one.
    pub(crate) async fn first(&mut self) -> io::Result<Option<Result<First, Broken>>> {
        let first = self.next(frame::first).await?;
        Ok(first.map(|first| first.map(|(first, _)| first)))
    }

    /// What the client gives as its password, `None` when it left instead.
    pub(crate) async fn password(&mut self) -> io::Result<Option<Result<String, Broken>>> {
        let password = self.next(frame::password).await?;
        Ok(password.map(|password| password.map(|(password, _)| password)))
    }

    /// The next messages.
    pub(crate) async fn messages(&mut self) -> io::Result<Came> {
        let mut messages = Vec::new();
        let mut room = Some(ROOM);
        // Those before are done.
        self.given = 0;
        while let Some(left) = room {
            let next = self.message().await?;
            let next = next.and_then(|(message, length)| {
                self.given = self.given.saturating_add(message.weight());
                self.count(self.arrived.capacity())?;
                Ok((message, length))
            });
            let (message, length) = match next {
                Ok(next) => next,
                Err(broken) => {
                    return Ok(Came {
                        messages,
                        broken: Some(broken),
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
            broken: None,
        })
    }

    /// The next message, and of how many bytes it is. That the client left is
    /// one too.
    async fn message(&mut self) -> io::Result<Result<(Message, usize), Broken>> {
        let message = self.next(frame::message).await?;
        Ok(message.unwrap_or(Ok((Message::Terminate, 0))))
    }

    /// What `read` finds next, and of how many bytes it is, once all of it
    /// came; `None` when the client left before that.
    async fn next<T>(
        &mut self,
        read: fn(&[u8]) -> frame::Read<T>,
    ) -> io::Result<Option<Result<(T, usize), Broken>>> {
        loop {
            let next = match read(self.rest()) {
                Ok(next) => next,
                Err(malformed) => return Ok(Some(Err(malformed.into()))),
            };
            if let Some((found, length)) = next {
                self.taken = self.taken.saturating_add(length);
                self.whole = self.whole.saturating_add(1);
                self.amid.end();
                return Ok(Some(Ok((found, length))));
            }
            match self.more().await? {
                More::Some => {}
                More::Over => return Ok(None),
                More::Crowded => return Ok(Some(Err(Broken::Crowded))),
            }
        }
    }

    fn rest(&self) -> &[u8] {
        self.arrived.get(self.taken..).unwrap_or_default()
    }

    /// Counts `arrived` bytes of what came, beside the messages that were
    /// read.
    fn count(&mut self, arrived: usize) -> Result<(), Broken> {
        let held = arrived.saturating_add(self.given).saturating_sub(FREE);
        self.load.hold(held).map_err(|_| Broken::Crowded)
    }

    /// Comes once the client left, also where it did not say so, which is looked at
    /// while what it sent is worked on. What else it sends is kept for later, as much as
    /// one read takes, past which nobody looks.
    pub(crate) async fn left(&mut self) {
        while self.rest().len() < READ_SIZE {
            match self.read().await {
                Ok(More::Some) => {}
                Ok(More::Over) | Err(_) => return,
                Ok(More::Crowded) => break,
            }
        }
        pending::<()>().await;
    }

    /// Reads what comes next, which the client is to go on with if it began a message.
    async fn more(&mut self) -> io::Result<More> {
        if !self.rest().is_empty() {
            self.amid.begin(self.whole.saturating_add(1));
        }
        self.read().await
    }

    /// Reads what comes next.
    async fn read(&mut self) -> io::Result<More> {
        drop(self.arrived.drain(..self.taken.min(self.arrived.len())));
        self.taken = 0;
        let (length, room) = (self.arrived.len(), self.arrived.capacity());
        let least = length.saturating_add(READ_SIZE);
        if room < least {
            // Twice as many, so that a long message moves seldom, but not
            // more than it takes.
            let long = frame::announced(&self.arrived).unwrap_or(0);
            let long = long.saturating_add(READ_SIZE);
            let more = room.saturating_mul(2).min(long).max(least);
            if self.count(more).is_err() {
                return Ok(More::Crowded);
            }
            self.arrived.reserve_exact(more.saturating_sub(length));
        } else if room > least.saturating_mul(4) {
            // One that was long is over.
            self.arrived.shrink_to(least);
            let _less = self.count(self.arrived.capacity());
        }
        let read = self.stream.read_buf(&mut self.arrived).await?;
        Ok(NonZeroUsize::new(read).map_or(More::Over, |_| More::Some))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_doors::{Amid, Load, Store};
    use tokio::io::{AsyncWriteExt as _, DuplexStream};
    use tokio::time::timeout;

    use super::{Broken, FREE, Line, READ_SIZE};
    use crate::frame::Message;

    /// A line whose client may take half of `room`, what tells where the
    /// client is, and the client.
    fn line(room: usize) -> (Line, Amid, DuplexStream) {
        let (near, far) = tokio::io::duplex(1 << 20);
        let (load, amid) = (Load::within(&Store::of(room), None), Amid::default());
        (Line::new(near, (load, amid.clone())), amid, far)
    }

    /// A message of `length` bytes.
    fn message(length: usize) -> Vec<u8> {
        let body = u32::try_from(length.saturating_sub(1)).unwrap();
        let mut message = vec![0; length];
        message[0] = b'Q';
        message[1..5].copy_from_slice(&body.to_be_bytes());
        message[5..].fill(b' ');
        *message.last_mut().unwrap() = 0;
        message
    }

    #[tokio::test]
    async fn a_client_that_leaves_is_noticed_and_what_it_sent_is_kept() {
        let (mut line, amid, mut far) = line(1 << 20);
        let waits = Duration::from_millis(20);
        let between = format!("{amid:?}");
        for part in [&message(50)[..], &message(60)[..30]] {
            far.write_all(part).await.unwrap();
            assert!(timeout(waits, line.left()).await.is_err(), "it is there");
        }
        // It is not it that takes its time while nobody reads.
        assert_eq!(format!("{amid:?}"), between);
        drop(far);
        line.left().await;
        line.left().await;
        let came = line.messages().await.unwrap().messages;
        assert_eq!(came.len(), 1, "{came:?}");
        let over = line.messages().await.unwrap().messages;
        assert!(matches!(over[..], [Message::Terminate]), "{over:?}");
    }

    #[tokio::test]
    async fn no_more_is_read_ahead_than_one_read_takes() {
        for reads in [1, 8] {
            let (mut line, _amid, mut far) = line(1 << 20);
            far.write_all(&message(READ_SIZE * reads)).await.unwrap();
            drop(far);
            let waits = Duration::from_millis(20);
            assert!(timeout(waits, line.left()).await.is_err());
            assert_eq!(line.arrived.len(), READ_SIZE);
            assert_eq!(line.messages().await.unwrap().messages.len(), 1);
        }
    }

    #[tokio::test]
    async fn a_client_is_amid_a_message_of_which_a_part_came() {
        let (mut line, amid, mut far) = line(1 << 20);
        let whole = message(100);
        let waits = Duration::from_millis(20);
        assert!(timeout(waits, line.messages()).await.is_err());
        let between = format!("{:?}", Amid::default());
        assert_eq!(format!("{amid:?}"), between, "nothing came");
        far.write_all(&whole[..50]).await.unwrap();
        assert!(timeout(waits, line.messages()).await.is_err());
        assert_ne!(format!("{amid:?}"), between, "a part came");
        far.write_all(&whole[50..]).await.unwrap();
        assert_eq!(line.messages().await.unwrap().messages.len(), 1);
        assert_eq!(format!("{amid:?}"), between, "all came");
    }

    #[tokio::test]
    async fn a_message_too_long_is_refused_before_all_of_it_came() {
        let (mut line, _amid, mut far) = line(2 * FREE);
        let whole = message(10 * FREE);
        far.write_all(&whole[..whole.len() - 1]).await.unwrap();
        let came = line.messages().await.unwrap();
        assert_eq!(came.broken, Some(Broken::Crowded));
        assert!(came.messages.is_empty());
    }

    #[tokio::test]
    async fn a_client_that_sends_nothing_more_takes_no_more_room() {
        let (mut line, _amid, mut far) = line(1 << 20);
        far.write_all(&message(9 * READ_SIZE)[..READ_SIZE])
            .await
            .unwrap();
        for _ in 0..3 {
            let waited = timeout(Duration::from_millis(20), line.messages()).await;
            assert!(waited.is_err());
        }
        assert_eq!(line.arrived.capacity(), 2 * READ_SIZE);
    }

    #[tokio::test]
    async fn room_for_a_long_message_is_let_go_after_it() {
        for (length, left) in [(3 * READ_SIZE, 4 * READ_SIZE), (5 * READ_SIZE, READ_SIZE)] {
            let (mut line, _amid, mut far) = line(1 << 20);
            far.write_all(&message(length)).await.unwrap();
            assert_eq!(line.messages().await.unwrap().messages.len(), 1);
            far.write_all(&message(10)).await.unwrap();
            assert_eq!(line.messages().await.unwrap().messages.len(), 1);
            assert_eq!(line.arrived.capacity(), left, "after {length}");
        }
    }
}
