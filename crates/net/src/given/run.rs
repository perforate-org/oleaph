//! Queries that clients send a node to run.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use oleaph_client::Reply;
use oleaph_consensus::{Duty, Replicated as _, Route};

use crate::Replica;

/// What runs the queries that clients send to this node: one of the
/// cluster's clients, inside it.
pub trait Running: Send + Sync + fmt::Debug {
    /// Runs `queries`, as `oleaph-query` writes them, once: what is to be
    /// told of them.
    ///
    /// Those that only read need not come to their end once whoever sent them is `gone`.
    fn run(
        self: Arc<Self>,
        queries: Vec<u8>,
        gone: Gone,
    ) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>>;
}

/// Comes once whoever asked is gone.
pub type Gone = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The answer to [`oleaph_client::Call::Run`] of `queries` on `replica`,
/// which `running` runs if the replica leads: they were sent here to be near
/// what the leader holds.
///
/// Those that change something run to their end, also when whoever sent them is
/// `gone`: what they change may be locked until then.
pub(crate) async fn ran(
    replica: &Replica,
    running: Option<Arc<dyn Running>>,
    (queries, gone): (Vec<u8>, Gone),
) -> Reply {
    if replica.duty() != Duty::Mine {
        return Reply::NotLeader(if let Route::Leader(leader) = replica.route() {
            Some(leader)
        } else {
            None
        });
    }
    let Some(running) = running else {
        return Reply::Failed("this node runs no queries".to_owned());
    };
    // Whether they changed anything is not known when they fall over.
    tokio::spawn(running.run(queries, gone))
        .await
        .map_or(Reply::Discarded(None), Reply::Ran)
}
