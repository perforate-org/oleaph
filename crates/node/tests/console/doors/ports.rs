//! Where a node of a test listens, when a test has to know before it starts.

use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::sync::Mutex;

/// Below what Linux, macOS and Windows hand out for port 0 and to clients, so
/// that no other socket is given one of these while no node listens there.
const PORTS: std::ops::Range<u16> = 20_000..32_000;

/// The even ports that say the odd one after each is taken, until this process
/// ends: each test may run in a process of its own.
static TAKEN: Mutex<Vec<TcpListener>> = Mutex::new(Vec::new());

/// An address of this machine for a node to listen on, over UDP or TCP, that
/// no other test is given before this one's process ends: a node that stops
/// may start there again.
pub(super) fn own_addr() -> String {
    let mut signs = PORTS.step_by(2).zip(PORTS.skip(1).step_by(2));
    let own = signs.find_map(|(sign, own)| {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, sign)).ok()?;
        let own = (Ipv4Addr::LOCALHOST, own);
        let _free = (UdpSocket::bind(own).ok()?, TcpListener::bind(own).ok()?);
        TAKEN.lock().unwrap().push(taken);
        Some(format!("{}:{}", own.0, own.1))
    });
    own.unwrap()
}
