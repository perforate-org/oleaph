//! The UDP socket an endpoint speaks from, and whether the system gives it
//! room enough.

use std::fmt;
use std::io;
use std::net::{SocketAddr, UdpSocket};

use socket2::{Domain, Protocol, Socket, Type};

/// The buffers a replica asks the system for, each way. The usual default,
/// about 200 KiB, overflows when a committee is busy: the blocks of a round
/// come from every other member at once, and datagrams dropped there wait
/// for the connection to find them lost.
const BUFFER: usize = 8 << 20;

/// How many times what it grants the system says a buffer has: Linux counts
/// as much again for its own notes.
#[cfg(target_os = "linux")]
const COUNTED: usize = 2;
#[cfg(not(target_os = "linux"))]
const COUNTED: usize = 1;

/// The system gives the socket less room for what comes in at once than a
/// busy committee sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cramped {
    granted: usize,
}

impl Cramped {
    /// That of a buffer the system says has `said` bytes, unless it is as
    /// large as was asked for.
    fn of(said: usize) -> Option<Self> {
        let granted = said.checked_div(COUNTED).unwrap_or(said);
        (granted < BUFFER).then_some(Self { granted })
    }
}

impl fmt::Display for Cramped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the system gives the node's socket {} bytes for what comes in at once, of the {BUFFER} it asks for: a busy committee's packets get lost there",
            self.granted
        )?;
        if cfg!(target_os = "linux") {
            write!(f, " (sysctl -w net.core.rmem_max={BUFFER})")?;
        }
        Ok(())
    }
}

/// A UDP socket bound to `addr`, with buffers as large as the system grants
/// up to [`BUFFER`], and whether that is less. An IPv6 one takes IPv4 too,
/// where the system lets it.
pub(crate) fn bound(addr: SocketAddr) -> io::Result<(UdpSocket, Option<Cramped>)> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        // Only an IPv6 peer reaches a socket the system keeps to IPv6.
        let _either = socket.set_only_v6(false);
    }
    // The system caps each at its ceiling rather than refuse it.
    socket.set_recv_buffer_size(BUFFER)?;
    socket.set_send_buffer_size(BUFFER)?;
    #[cfg(target_os = "linux")]
    {
        use rustix::net::sockopt;
        // One that may run the network passes the ceiling.
        let _received = sockopt::set_socket_recv_buffer_size_force(&socket, BUFFER);
        let _sent = sockopt::set_socket_send_buffer_size_force(&socket, BUFFER);
    }
    let cramped = Cramped::of(socket.recv_buffer_size()?);
    socket.bind(&addr.into())?;
    Ok((socket.into(), cramped))
}

#[cfg(test)]
mod tests {
    use super::{BUFFER, COUNTED, Cramped, bound};

    #[test]
    fn a_socket_with_less_room_than_it_asks_for_is_cramped() {
        assert_eq!(Cramped::of(BUFFER * COUNTED), None, "as much as it asks");
        assert_eq!(Cramped::of(usize::MAX), None, "more");
        let cramped = Cramped::of((BUFFER - 1) * COUNTED).unwrap();
        assert!(cramped.to_string().contains("8388607 bytes"), "{cramped}");
    }

    #[test]
    fn a_bound_socket_tells_whether_it_is_cramped() {
        let (socket, cramped) = bound("127.0.0.1:0".parse().unwrap()).unwrap();
        assert_ne!(socket.local_addr().unwrap().port(), 0);
        let said = socket2::SockRef::from(&socket).recv_buffer_size();
        assert_eq!(cramped, Cramped::of(said.unwrap()));
    }
}
