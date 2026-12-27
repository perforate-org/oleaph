//! The doors clients come in by, over TCP, and how many may be in at once.
//!
//! Each connection holds a file open, of which a process may have so many.
//! Were clients to take them all, only by connecting, a node could open no
//! next file of its log, and its replicas would stop. So the doors of a
//! process share one [`Room`], which leaves it files of its own: one more
//! client than fits is turned away, and the others stay.

mod files;

use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

pub use files::widen;

/// How long a door waits after it fails to take a client, before it tries
/// again, so that it does not spin.
const PAUSE: Duration = Duration::from_millis(50);

/// The room of this process.
static HERE: LazyLock<Room> = LazyLock::new(|| Room::of(files::for_clients(widen())));

/// The next client that comes in by `listener`, into the room all doors of
/// this process share.
pub async fn next(listener: &TcpListener) -> Guest {
    HERE.next(listener).await
}

/// How many clients may be in at once, whichever door they came by.
#[derive(Debug, Clone)]
pub struct Room {
    most: usize,
    taken: Arc<AtomicUsize>,
}

impl Room {
    /// Room for `most` clients.
    #[must_use]
    pub fn of(most: usize) -> Self {
        Self {
            most,
            taken: Arc::default(),
        }
    }

    /// The next client that comes in by `listener` and finds room: it turns
    /// away those that do not.
    pub async fn next(&self, listener: &TcpListener) -> Guest {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(PAUSE).await;
                continue;
            };
            if let Some(place) = self.place() {
                // Without it an answer may only take longer to arrive.
                let _delayed = stream.set_nodelay(true);
                return Guest {
                    stream,
                    _place: place,
                };
            }
        }
    }

    /// A place, unless all are taken.
    fn place(&self) -> Option<Place> {
        let more = |taken: usize| taken.checked_add(1).filter(|taken| *taken <= self.most);
        let before = self
            .taken
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, more);
        before.is_ok().then(|| Place(Arc::clone(&self.taken)))
    }
}

/// A client's place in a [`Room`], which it leaves when dropped.
#[derive(Debug)]
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        let _before = self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A client's connection, which takes a place in its [`Room`] for as long
/// as it is open.
#[derive(Debug)]
pub struct Guest {
    // Dropped first: a place is free once its file is closed.
    stream: TcpStream,
    _place: Place,
}

impl Guest {
    /// Whether it comes from this machine, so that nobody on a network reads
    /// what it says. One that something here passes on does too.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.origin().is_some_and(|origin| origin.is_loopback())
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
        Pin::new(&mut self.stream).poll_write(cx, buf)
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
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests;
