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
use oleaph_storage::{Command, Destinations, OutcallId, Outcalled, Request};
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
        let replicas = store.replicas().into_iter().filter(|replica| {
            let duty = replica.is_initialized().then(|| replica.duty());
            sends(replica.shard_id(), duty)
        });
        for replica in replicas {
            let (destinations, awaited) = replica.read_local(|state| {
                let kv = state.kv();
                let awaited: Vec<(OutcallId, Request)> = kv
                    .outbox()
                    .filter_map(|(id, sent)| Some((id, sent.outcall().request()?.clone())))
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
    fn fly(&self, replica: Arc<Replica>, id: OutcallId, outcall: Request, allowed: Destinations) {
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

/// Whether a replica of `shard` whose duty is `duty`, `None` until the
/// replica holds a state, sends its shard's outcalls: when it leads a
/// shard that is not the meta shard, which runs no apps.
fn sends(shard: ShardId, duty: Option<Duty>) -> bool {
    shard != ShardId::META && duty == Some(Duty::Mine)
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::Duty;
    use oleaph_shard::ShardId;

    use std::time::Duration;

    use oleaph_storage::{OutcallId, Version};

    use super::{Sending, sends};

    #[test]
    fn only_the_leader_of_a_shard_that_runs_apps_sends() {
        let shard = ShardId::new(3);
        assert!(sends(shard, Some(Duty::Mine)));
        assert!(!sends(shard, Some(Duty::Others)), "a follower");
        assert!(!sends(shard, None), "a replica with no state yet");
        assert!(!sends(ShardId::META, Some(Duty::Mine)), "the meta shard");
    }

    #[tokio::test]
    async fn an_outcall_in_flight_is_not_sent_again() {
        let sending = Sending::new(oleaph_http::Sender::new(Duration::from_secs(1)).unwrap());
        let shard = ShardId::new(3);
        let id = OutcallId::new(Version::new(5), 0);
        assert!(sending.take_off(shard, id), "first");
        assert!(!sending.take_off(shard, id), "already flying");
        assert!(sending.take_off(ShardId::new(4), id), "another shard's");
    }
}
