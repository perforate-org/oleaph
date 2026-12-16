//! Sending what the apps of the shards this node leads asked for.
//!
//! A call of an app may ask for HTTP requests; the shard keeps each in
//! its outbox until an answer applies. The leader of each shard looks at
//! its outbox every [`EVERY`], sends each request it is not sending
//! already, and proposes what came back, or why nothing did, as
//! [`Command::Outcalled`]. A request whose answer did not apply, as when
//! leadership moved, is sent again by whoever leads next, with the same
//! `Idempotency-Key`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_http::Sender;
use oleaph_net::{Replica, Store};
use oleaph_shard::ShardId;
use oleaph_storage::{Command, Destinations, Outcall, OutcallId, Outcalled};
use tokio::time::Interval;

/// How often a leader looks at its shards' outboxes.
pub const EVERY: Duration = Duration::from_millis(100);

/// How long a request may take before it counts as unanswered.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The outcalls this node is sending, what sends them, and when it next
/// looks for more.
#[derive(Debug)]
pub struct Sending {
    sender: Sender,
    flying: Arc<Mutex<BTreeSet<(ShardId, OutcallId)>>>,
    looks: Interval,
}

impl Sending {
    /// Sends with `sender`, nothing in flight yet.
    #[must_use]
    pub fn new(sender: Sender) -> Self {
        Self {
            sender,
            flying: Arc::default(),
            looks: tokio::time::interval(EVERY),
        }
    }

    /// Waits for the next look, then starts sending each outcall the
    /// shards this node leads await and it is not sending yet.
    pub async fn look(&mut self, store: &Store) {
        let _now = self.looks.tick().await;
        for replica in store.replicas().into_iter().filter(leads) {
            let (destinations, awaited) = replica.read_local(|state| {
                let kv = state.kv();
                let awaited: Vec<(OutcallId, Outcall)> = kv
                    .outbox()
                    .map(|(id, sent)| (id, sent.outcall().clone()))
                    .collect();
                (kv.destinations().clone(), awaited)
            });
            let shard = replica.shard_id();
            for (id, outcall) in awaited
                .into_iter()
                .filter(|(id, _)| self.take_off(shard, *id))
            {
                self.fly(Arc::clone(&replica), id, outcall, destinations.clone());
            }
        }
    }

    /// Marks `id` of `shard` as in flight: whether it was not already.
    fn take_off(&self, shard: ShardId, id: OutcallId) -> bool {
        self.flying
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((shard, id))
    }

    /// Sends `outcall`, then proposes its answer on `replica`.
    fn fly(&self, replica: Arc<Replica>, id: OutcallId, outcall: Outcall, allowed: Destinations) {
        let sender = self.sender.clone();
        let flying = Arc::clone(&self.flying);
        drop(tokio::spawn(async move {
            let fetched = sender.send(id, &outcall, &allowed).await;
            // An answer that does not apply is sent again on a later look.
            drop(
                replica
                    .propose(Command::Outcalled(Outcalled::new(id, fetched)))
                    .await,
            );
            let _landed = flying
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&(replica.shard_id(), id));
        }));
    }
}

/// Whether this node leads `replica`, of a shard that is not the meta
/// shard, which runs no apps.
fn leads(replica: &Arc<Replica>) -> bool {
    replica.shard_id() != ShardId::META && replica.is_initialized() && replica.duty() == Duty::Mine
}
