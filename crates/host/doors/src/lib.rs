//! The doors clients come in by, over TCP, and how many may be in at once.
//!
//! Each connection holds a file open, of which a process may have so many.
//! Were clients to take them all, only by connecting, a node could open no
//! next file of its log, and its replicas would stop. So the doors of a
//! process share one [`Room`], which leaves it files of its own: one more
//! client than fits is turned away, and the others stay.
//!
//! Nor may those from one network take all of that room, or those who come
//! by one door leave none for those who come by another: an operator still
//! gets in while strangers crowd a public door. A client that is gone, or
//! that takes nothing of what it is sent, loses its place. One that a door
//! shuts on hears why, even while it is still sending: see [`Guest`].
//!
//! What clients send a process holds in memory until it answers, which they
//! share alike: a [`Load`] is what it holds of one request, and [`Patience`]
//! how long it waits for the rest. How often those from each network ask, and
//! fail to prove who they are, is on record: see [`senders`]. Where
//! [`Proxies`] are in front, they say who those are.

mod amid;
mod budgets;
mod files;
pub mod listening;
mod load;
mod network;
mod proxies;
mod room;
pub mod senders;

use std::io;
use std::mem::MaybeUninit;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::LazyLock;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, Sleep, sleep};

pub use amid::Amid;
use amid::Hearing;
pub use budgets::{Allowance, Budgets, Moment, Pace, Spent};
pub use files::widen;
pub use load::{Full, Load, Patience, Store, allow_unanswered};
pub use network::Network;
pub use proxies::{Proxies, Unaddressed};
pub use room::Room;
use room::{Place, Ward};

/// How long a door waits after it fails to take a client, before it tries
/// again, so that it does not spin.
const PAUSE: Duration = Duration::from_millis(50);
/// How long nothing comes from a client before the system asks whether it is
/// still there, and how often it asks from then on.
const QUIET: Duration = Duration::from_secs(60);
/// See [`QUIET`].
const ASKED: Duration = Duration::from_secs(15);
/// How long a client may take nothing of what waits to be sent to it.
const STALLED: Duration = Duration::from_secs(60);
/// How long a client that was told all may go on, and how long it may say
/// nothing until then, before its connection closes.
const PARTING: Duration = Duration::from_secs(30);
/// See [`PARTING`].
const SILENT: Duration = Duration::from_secs(5);

/// The room of this process.
static HERE: LazyLock<Room> = LazyLock::new(|| Room::of(files::for_clients(widen())));

/// Lets `most` clients from one network be in this process at once, whichever
/// door they come by.
pub fn allow_each(most: NonZeroUsize) {
    HERE.allow_each(most);
}

/// A door that clients come in by.
#[derive(Debug)]
pub struct Door {
    listener: TcpListener,
    ward: Ward,
    proxies: Proxies,
}

impl Door {
    /// The door at `listener`, into the room that all doors of this process
    /// share.
    #[must_use]
    pub fn new(listener: TcpListener) -> Self {
        Self::into_room(listener, &HERE)
    }

    /// The door at `listener`, into `room`.
    #[must_use]
    pub fn into_room(listener: TcpListener, room: &Room) -> Self {
        Self {
            listener,
            ward: room.ward(),
            proxies: Proxies::here(),
        }
    }

    /// The next client that comes in and finds room: it turns away those that
    /// do not.
    pub async fn next(&self) -> Guest {
        loop {
            let Ok((stream, from)) = self.listener.accept().await else {
                sleep(PAUSE).await;
                continue;
            };
            let origin = from.ip().to_canonical();
            if let Some(place) = self.ward.place(self.proxies.network(origin)) {
                // Without it an answer may only take longer to arrive.
                let _delayed = stream.set_nodelay(true);
                // Without it one that is gone may keep its place.
                let kept = TcpKeepalive::new().with_time(QUIET).with_interval(ASKED);
                let _forgotten = SockRef::from(&stream).set_tcp_keepalive(&kept);
                return Guest {
                    stream,
                    origin,
                    hearing: Hearing::default(),
                    stall: Stall::default(),
                    parting: None,
                    place,
                };
            }
        }
    }
}

/// How long a client has taken nothing of what waits to be sent to it.
#[derive(Debug, Default)]
struct Stall(Option<Pin<Box<Sleep>>>);

impl Stall {
    /// What came of sending, `sent`, unless it has waited too long.
    fn over<T>(&mut self, cx: &mut Context<'_>, sent: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if sent.is_ready() {
            self.0 = None;
            return sent;
        }
        let waited = self.0.get_or_insert_with(|| Box::pin(sleep(STALLED)));
        waited
            .as_mut()
            .poll(cx)
            .map(|()| Err(io::ErrorKind::TimedOut.into()))
    }
}

/// A client that was told all there is to tell, and may still be sending.
#[derive(Debug)]
struct Parting {
    /// When it is let go whatever it does.
    last: Instant,
    /// When it is unless it says something.
    silent: Pin<Box<Sleep>>,
}

impl Parting {
    fn begin() -> Self {
        let now = Instant::now();
        Self {
            last: after(now, PARTING),
            silent: Box::pin(sleep(SILENT)),
        }
    }

    /// Hears `stream` out, and forgets what it says: ready once it is to be
    /// closed.
    fn poll(&mut self, cx: &mut Context<'_>, stream: &mut TcpStream) -> Poll<()> {
        let mut said = [MaybeUninit::uninit(); 4096];
        loop {
            let mut said = ReadBuf::uninit(&mut said);
            let Poll::Ready(heard) = Pin::new(&mut *stream).poll_read(cx, &mut said) else {
                return self.silent.as_mut().poll(cx);
            };
            let now = Instant::now();
            if heard.is_err() || said.filled().is_empty() || now >= self.last {
                return Poll::Ready(());
            }
            let silent = after(now, SILENT).min(self.last);
            self.silent.as_mut().reset(silent);
        }
    }
}

/// `long` after `now`.
fn after(now: Instant, long: Duration) -> Instant {
    now.checked_add(long).unwrap_or(now)
}

/// A client's connection, which takes a place in its [`Room`] for as long
/// as it is open.
///
/// Shutting it down tells the client that nothing more comes, and then hears
/// it out for a while. Were it closed while the client is still sending, the
/// system would reset the connection, and the client might never read the last
/// that it was told, such as why it was refused (RFC 9112, 9.6).
#[derive(Debug)]
pub struct Guest {
    // Dropped first: a place is free once its file is closed.
    stream: TcpStream,
    origin: IpAddr,
    hearing: Hearing,
    stall: Stall,
    parting: Option<Parting>,
    place: Place,
}

/// The addresses of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "a connection has two ends")]
pub struct Ends {
    /// Where the client is.
    pub client: SocketAddr,
    /// Where it came to.
    pub server: SocketAddr,
}

impl Guest {
    /// Whether it comes from this machine, so that nobody on a network reads
    /// what it says. One that something here passes on does too.
    #[must_use]
    pub const fn is_local(&self) -> bool {
        self.origin.is_loopback()
    }

    /// The network it comes from: `None` for this machine, or for a proxy in
    /// front of this process, which speaks for many ([`Proxies`]).
    #[must_use]
    pub const fn network(&self) -> Option<Network> {
        self.place.network()
    }

    /// The address it comes from, that of whatever passed it on if something
    /// did.
    #[must_use]
    pub const fn origin(&self) -> IpAddr {
        self.origin
    }

    /// What says when it is in the middle of something, and is to go on with
    /// it.
    #[must_use]
    pub fn amid(&self) -> Amid {
        self.hearing.amid()
    }

    /// The first byte that waits to be read, once there is one: `None` when
    /// the client left without.
    ///
    /// # Errors
    ///
    /// When the connection broke.
    pub async fn first(&self) -> io::Result<Option<u8>> {
        let mut first = [0; 1];
        let length = self.stream.peek(&mut first).await?;
        Ok(first.first().copied().filter(|_| length > 0))
    }

    /// The addresses that it came from and to: `None` once it is gone.
    #[must_use]
    pub fn ends(&self) -> Option<Ends> {
        let canonical = |at: SocketAddr| SocketAddr::new(at.ip().to_canonical(), at.port());
        Some(Ends {
            client: canonical(self.stream.peer_addr().ok()?),
            server: canonical(self.stream.local_addr().ok()?),
        })
    }
}

impl AsyncRead for Guest {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let came = Pin::new(&mut self.stream).poll_read(cx, buf);
        let bytes = buf.filled().len().saturating_sub(before);
        self.hearing.over(cx, came, bytes)
    }
}

impl AsyncWrite for Guest {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.stall.over(cx, sent)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.parting.is_none() {
            ready!(Pin::new(&mut this.stream).poll_shutdown(cx))?;
        }
        let parting = this.parting.get_or_insert_with(Parting::begin);
        parting.poll(cx, &mut this.stream).map(Ok)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.stall.over(cx, sent)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests;
