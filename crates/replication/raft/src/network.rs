//! The boundary between a replica and whatever carries its messages.
//!
//! A [`Transport`] opens a [`Connection`] to a peer, and a connection
//! turns one [`Message`] into one [`Response`], so the QUIC transport and
//! the deterministic simulator plug into a store the same way and differ
//! only in how bytes travel.

use std::future::Future;
use std::io;
use std::time::Duration;

use crate::types::{NodeId, Peer};
use rpc::{Message, Response};

pub(crate) mod rpc;

/// Why a request got no answer.
#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    /// The peer could not be reached, or the connection broke: try again
    /// later.
    Unreachable(io::Error),
    /// No answer came within the deadline.
    Timeout,
}

/// Opens connections to peers. Clones open connections from the same
/// endpoint.
pub trait Transport: Clone + Send + Sync + 'static {
    /// A connection to one peer.
    type Connection: Connection;

    /// A connection to `target`, reached and authenticated as `peer`
    /// describes. It may connect lazily, on its first request.
    fn connect(&self, target: NodeId, peer: &Peer) -> Self::Connection;
}

/// Carries messages to one peer and brings back its answers.
pub trait Connection: Send + Sync + 'static {
    /// Sends `message` and waits at most `deadline` for the response.
    fn call(
        &mut self,
        message: Message,
        deadline: Duration,
    ) -> impl Future<Output = Result<Response, Failure>> + Send;

    /// Sends `message`, which nothing answers, after those posted before
    /// it, waiting at most `deadline` to hand it over. A message it could
    /// not hand over is lost, as the network may lose one.
    fn post(&mut self, message: Message, deadline: Duration) -> impl Future<Output = ()> + Send {
        async move {
            let _answer = self.call(message, deadline).await;
        }
    }
}
