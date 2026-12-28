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
//! that takes nothing of what it is sent, loses its place.
//!
//! What clients send a process holds in memory until it answers, which they
//! share alike: a [`Load`] is what it holds of one request, and [`Patience`]
//! how long it waits for the rest.

mod files;
mod load;
mod network;
mod room;

use std::fmt;
use std::io;
use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::LazyLock;
use std::task::{Context, Poll};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Sleep, sleep};

pub use files::widen;
pub use load::{Full, Load, Patience, Store, allow_unanswered};
pub use network::Network;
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
            if let Some(place) = self.ward.place(Network::of(from.ip())) {
                // Without it an answer may only take longer to arrive.
                let _delayed = stream.set_nodelay(true);
                // Without it one that is gone may keep its place.
                let kept = TcpKeepalive::new().with_time(QUIET).with_interval(ASKED);
                let _forgotten = SockRef::from(&stream).set_tcp_keepalive(&kept);
                return Guest {
                    stream,
                    stall: Stall::default(),
                    place,
                };
            }
        }
    }
}

/// How long a client has taken nothing of what waits to be sent to it.
#[derive(Default)]
struct Stall(Option<Pin<Box<Sleep>>>);

impl fmt::Debug for Stall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Stall").field(&self.0.is_some()).finish()
    }
}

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

/// A client's connection, which takes a place in its [`Room`] for as long
/// as it is open.
#[derive(Debug)]
pub struct Guest {
    // Dropped first: a place is free once its file is closed.
    stream: TcpStream,
    stall: Stall,
    place: Place,
}

impl Guest {
    /// Whether it comes from this machine, so that nobody on a network reads
    /// what it says. One that something here passes on does too.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.origin().is_some_and(|origin| origin.is_loopback())
    }

    /// The network it comes from, `None` for this machine.
    #[must_use]
    pub const fn network(&self) -> Option<Network> {
        self.place.network()
    }

    /// The address it comes from, that of whatever passed it on if something
    /// did: `None` once it is gone.
    #[must_use]
    pub fn origin(&self) -> Option<IpAddr> {
        let peer = self.stream.peer_addr().ok()?;
        Some(peer.ip().to_canonical())
    }
}

impl AsyncRead for Guest {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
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
        Pin::new(&mut self.stream).poll_shutdown(cx)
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
