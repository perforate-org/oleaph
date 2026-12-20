//! Sending what the apps of the shards this node leads asked for.
//!
//! A call of an app may ask for HTTP requests, send messages to other
//! apps of its namespace, and set timers; the shard keeps each in its
//! outbox until an answer applies. The leader of each shard looks at its outbox every
//! [`EVERY`], sends each request or message it is not sending already,
//! and proposes what came back, or why nothing did, as
//! [`Command::Outcalled`]. A request whose answer did not apply, as when
//! leadership moved, is sent again by whoever leads next, with the same
//! `Idempotency-Key`; a message is delivered again, and the shard that
//! took it answers with its first reply. A message that could not be
//! delivered yet, as when its shard had no leader, is tried again on a
//! later look. A timer fires once this node's clock reaches its moment;
//! a firing that applies before the shard's clock does is tried again.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use oleaph_client::{Client, Direct, Error};
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_http::Sender;
use oleaph_net::{Quic, Replica, Store, Wall};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{
    Abort, Call, Command, Deadline, Destinations, Interpreted, Message, OutcallId, Outcalled,
    Replied, Request, Unanswered,
};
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
    client: Arc<Client<Quic, Wall>>,
    flying: Flying,
    looks: Interval,
}

impl Sending {
    /// Sends requests with `sender` and messages with `client`, nothing
    /// in flight yet.
    #[must_use]
    pub fn new(sender: Sender, client: Client<Quic, Wall>) -> Self {
        Self {
            sender,
            client: Arc::new(client),
            flying: Flying::default(),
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
        let now = Deadline::of(SystemTime::now());
        for replica in replicas {
            let (namespace, destinations, outbox) = replica.read_local(|state| {
                let kv = state.kv();
                let outbox: Vec<(OutcallId, Awaited)> = kv
                    .outbox()
                    .filter_map(|(id, sent)| Some((id, Awaited::of(sent.outcall(), now)?)))
                    .collect();
                (state.shard().namespace(), kv.destinations().clone(), outbox)
            });
            let shard = replica.shard_id();
            for (id, awaited) in outbox
                .into_iter()
                .filter(|(id, _)| self.flying.take_off(shard, *id))
            {
                self.start(
                    Arc::clone(&replica),
                    (namespace, id),
                    awaited,
                    &destinations,
                );
            }
        }
    }

    /// Starts sending `awaited`, the outcall `id` of `replica`'s shard of
    /// `namespace`, whose apps may call the places `allowed`.
    fn start(
        &self,
        replica: Arc<Replica>,
        (namespace, id): (NamespaceId, OutcallId),
        awaited: Awaited,
        allowed: &Destinations,
    ) {
        let flying = self.flying.clone();
        let landing = (replica.shard_id(), id);
        let replied = match awaited {
            Awaited::Request(request) => {
                let sender = self.sender.clone();
                let allowed = allowed.clone();
                tokio::spawn(async move {
                    Some(Outcalled::new(
                        id,
                        sender.send(id, &request, &allowed).await,
                    ))
                })
            }
            Awaited::Message(message) => {
                let client = Arc::clone(&self.client);
                tokio::spawn(async move {
                    let reply = deliver(&client, namespace, &message).await?;
                    Some(Outcalled::replied(id, reply))
                })
            }
            Awaited::Due => tokio::spawn(async move { Some(Outcalled::fired(id)) }),
        };
        drop(tokio::spawn(async move {
            if let Ok(Some(outcalled)) = replied.await {
                // An answer that does not apply is sent again, or the
                // message delivered again and answered alike, on a later
                // look.
                drop(replica.propose(Command::Outcalled(outcalled)).await);
            }
            flying.land(landing);
        }));
    }
}

/// The outcalls this node is sending, by shard.
#[derive(Debug, Clone, Default)]
struct Flying(Arc<Mutex<BTreeSet<(ShardId, OutcallId)>>>);

impl Flying {
    /// Marks `id` of `shard` as in flight: whether it was not already.
    fn take_off(&self, shard: ShardId, id: OutcallId) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((shard, id))
    }

    /// Marks `landed` as no longer in flight.
    fn land(&self, landed: (ShardId, OutcallId)) {
        let _flew = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&landed);
    }
}

/// Delivers `message`, kept by a shard of `namespace`, through `client`:
/// what it came to, or `None` when it is to be delivered again.
async fn deliver(
    client: &Client<Quic, Wall>,
    namespace: NamespaceId,
    message: &Message,
) -> Option<Replied> {
    let call = Call::delivered(message)?;
    // A client that learned nothing new routes as it knew.
    let _learned = client.learn().await;
    replied(Direct::new(client).run_call(namespace, &call).await)
}

/// An outcall a shard awaits the answer to, as this node sends it.
#[derive(Debug, PartialEq, Eq)]
enum Awaited {
    Request(Request),
    Message(Message),
    /// A timer whose moment came.
    Due,
}

impl Awaited {
    /// What this node sends for `outcall` at `now`: nothing yet for a
    /// timer whose moment has not come.
    fn of(outcall: &oleaph_storage::Outcall, now: Deadline) -> Option<Self> {
        if let Some(due) = outcall.due() {
            return (due <= now).then_some(Self::Due);
        }
        outcall
            .request()
            .map(|request| Self::Request(request.clone()))
            .or_else(|| {
                outcall
                    .message()
                    .map(|message| Self::Message(message.clone()))
            })
    }
}

/// What a delivery of a message that `ran` came to tells its sender, or
/// `None` when it is to be delivered again: what the procedure replied,
/// [`Unanswered::Expired`] when it came too late, and
/// [`Unanswered::Refused`] when the app would not take it, or its keys lie
/// on more than one shard.
fn replied(ran: Result<Interpreted, Error>) -> Option<Replied> {
    match ran {
        Ok(reply) => Some(Ok(reply)),
        Err(Error::Refused(Abort::Expired)) => Some(Err(Unanswered::Expired)),
        Err(Error::Refused(abort)) if refuses(&abort) => Some(Err(Unanswered::Refused)),
        Err(Error::Failed(_)) => Some(Err(Unanswered::Refused)),
        Err(_) => None,
    }
}

/// Whether `abort` refuses a message for good: the app is not installed,
/// or its keys are not its to touch.
const fn refuses(abort: &Abort) -> bool {
    matches!(
        abort,
        Abort::Uninstalled
            | Abort::Ungranted
            | Abort::Undeclared(_)
            | Abort::Guarded
            | Abort::Unscripted
    )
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

    use oleaph_storage::{OutcallId, Version};

    use oleaph_client::Error;
    use oleaph_storage::{Abort, Interpreted, Unanswered};

    use super::{Awaited, Flying, replied, sends};

    #[test]
    fn a_timer_is_fired_once_its_moment_comes() {
        use oleaph_storage::{Deadline, Method, Outcall, Recipient};
        let timer = Outcall::to(Recipient::Later(Deadline::new(100)), b"rang");
        assert_eq!(Awaited::of(&timer, Deadline::new(99)), None, "not yet");
        assert_eq!(Awaited::of(&timer, Deadline::new(100)), Some(Awaited::Due));
        let request = Outcall::new(Method::Get, "https://x", 1, b"h");
        assert!(
            matches!(
                Awaited::of(&request, Deadline::new(0)),
                Some(Awaited::Request(_))
            ),
            "a request is sent whenever"
        );
    }

    #[test]
    fn a_delivery_tells_its_sender_what_it_came_to_or_is_made_again() {
        let reply = Interpreted::Replied(b"ok".to_vec());
        assert_eq!(replied(Ok(reply.clone())), Some(Ok(reply)));
        assert_eq!(
            replied(Err(Error::Refused(Abort::Expired))),
            Some(Err(Unanswered::Expired))
        );
        for refused in [
            Error::Refused(Abort::Uninstalled),
            Error::Refused(Abort::Ungranted),
            Error::Refused(Abort::Undeclared(b"k".to_vec())),
            Error::Refused(Abort::Guarded),
            Error::Refused(Abort::Unscripted),
            Error::Failed("on two shards".to_owned()),
        ] {
            assert_eq!(replied(Err(refused)), Some(Err(Unanswered::Refused)));
        }
        for again in [
            Error::Contended,
            Error::Uncertain,
            Error::Refused(Abort::Unawaited),
        ] {
            assert_eq!(replied(Err(again)), None);
        }
    }

    #[test]
    fn only_the_leader_of_a_shard_that_runs_apps_sends() {
        let shard = ShardId::new(3);
        assert!(sends(shard, Some(Duty::Mine)));
        assert!(!sends(shard, Some(Duty::Others)), "a follower");
        assert!(!sends(shard, None), "a replica with no state yet");
        assert!(!sends(ShardId::META, Some(Duty::Mine)), "the meta shard");
    }

    #[test]
    fn an_outcall_in_flight_is_not_sent_again_until_it_lands() {
        let flying = Flying::default();
        let shard = ShardId::new(3);
        let id = OutcallId::new(Version::new(5), 0);
        assert!(flying.take_off(shard, id), "first");
        assert!(!flying.take_off(shard, id), "already flying");
        assert!(flying.take_off(ShardId::new(4), id), "another shard's");
        flying.land((shard, id));
        assert!(flying.take_off(shard, id), "landed");
    }
}
