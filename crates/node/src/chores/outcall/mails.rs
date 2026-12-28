//! Carrying what apps ask of daemons, and the answers back.
//!
//! The leader of a CFT shard has a task for each daemon that the shard's
//! apps ever asked something of: a [`Courier`] between the shard and the
//! daemon's mailbox, which lies in the same space, on this shard or another.
//! It stops as the leader does, and the next leader's goes on.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::{Client, Error};
use oleaph_consensus::Replicated as _;
use oleaph_lenticel::{Courier, DaemonName, OleaphMailbox, Outbox, Round, Told};
use oleaph_net::{Near, Replica, Wall};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{AnyMedium, Deadline, KvStateOn, MailId, OutcallId, Outcalled, Sent};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::{EVERY, hand};

/// How long a courier waits at most between two looks for answers.
const SLOWEST: Duration = Duration::from_secs(1);

/// The outcalls that are mails to a daemon.
type Mails = BTreeSet<OutcallId>;

/// The couriers of the shards this node leads.
#[derive(Debug, Default)]
pub(super) struct Couriers(BTreeMap<(ShardId, DaemonName), Carrying>);

/// A courier's task, which stops when this is dropped.
#[derive(Debug)]
struct Carrying {
    task: JoinHandle<()>,
    /// The mails its shard awaits answers to.
    mails: watch::Sender<Mails>,
}

impl Drop for Carrying {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Couriers {
    /// Has a courier carry the mails of each shard of `led` to each daemon
    /// its apps asked something of, and stops those of any other.
    pub(super) fn look(&mut self, led: &[Arc<Replica>], client: &Arc<Client<Near, Wall>>) {
        let mut asked = BTreeSet::new();
        for replica in led {
            for (daemon, mails) in replica.read_local(|state| mails(state.kv())) {
                let of = (replica.shard_id(), daemon);
                let start = || Carrying::start((replica, client), &of.1);
                let carrying = self.0.entry(of.clone()).or_insert_with(start);
                carrying.awaits(mails);
                let _new = asked.insert(of);
            }
        }
        self.0.retain(|of, _| asked.contains(of));
    }
}

/// The mails that the shard whose keys are `kv` awaits answers to, by the
/// daemon they are for: also of those it awaits none of now.
fn mails(kv: &KvStateOn<AnyMedium>) -> BTreeMap<DaemonName, Mails> {
    let asked = kv
        .asked_daemons()
        .map(|daemon| (daemon.clone(), Mails::new()));
    let mut asked: BTreeMap<_, _> = asked.collect();
    for (id, sent) in kv.outbox() {
        let mails = sent
            .outcall()
            .mail()
            .and_then(|mail| asked.get_mut(mail.daemon()));
        if let Some(mails) = mails {
            let _new = mails.insert(id);
        }
    }
    asked
}

impl Carrying {
    /// Starts carrying the mails of the shard of `replica` to `daemon`, whose
    /// mailbox `client` reaches.
    fn start(
        (replica, client): (&Arc<Replica>, &Arc<Client<Near, Wall>>),
        daemon: &DaemonName,
    ) -> Self {
        let post = Post {
            replica: Arc::clone(replica),
            client: Arc::clone(client),
        };
        let (mails, awaited) = watch::channel(Mails::new());
        let mailbox = OleaphMailbox::new(Arc::clone(&post.client), post.space(), daemon);
        let task = tokio::spawn(carry(
            Arc::clone(client),
            Courier::new(mailbox, post),
            awaited,
        ));
        Self { task, mails }
    }

    /// Tells the courier of the `mails` its shard awaits answers to, if they
    /// changed.
    fn awaits(&self, mails: Mails) {
        let _changed = self.mails.send_if_modified(|known| {
            let changed = *known != mails;
            *known = mails;
            changed
        });
    }
}

/// Has `courier` carry the mails `awaited` tells of, for good.
async fn carry(
    client: Arc<Client<Near, Wall>>,
    mut courier: Courier<Client<Near, Wall>, Post>,
    mut awaited: watch::Receiver<Mails>,
) {
    let mut pause = EVERY;
    loop {
        let mails = awaited.borrow_and_update().clone();
        let now = Deadline::of(SystemTime::now());
        let round = courier.round(&mails, now).await;
        pause = match round {
            Ok(Round::Moved) => EVERY,
            Ok(Round::Done | Round::Waiting | _) | Err(_) => slower(pause),
        };
        if round.is_err() {
            let _learned = client.learn().await;
        }
        let changed = awaited.changed();
        let told = if round == Ok(Round::Done) {
            changed.await
        } else {
            tokio::time::timeout(pause, changed).await.unwrap_or(Ok(()))
        };
        if told.is_err() {
            return;
        }
    }
}

/// Twice as long as `pause`, up to [`SLOWEST`].
fn slower(pause: Duration) -> Duration {
    pause.saturating_mul(2).min(SLOWEST)
}

/// The outbox of a shard this node leads.
#[derive(Debug)]
struct Post {
    replica: Arc<Replica>,
    client: Arc<Client<Near, Wall>>,
}

impl Post {
    fn space(&self) -> SpaceId {
        self.replica.read_local(|state| state.shard().space())
    }
}

impl Outbox for Post {
    fn awaited(&self, id: OutcallId) -> Option<Sent> {
        self.replica
            .read_local(|state| state.kv().awaited(id).cloned())
    }

    async fn settled(&self, mails: &[(MailId, Vec<u8>)]) -> Result<Vec<MailId>, Error> {
        let settled = self.replica.read(|reading| {
            let outbox = reading.kv().outbox();
            let awaited =
                outbox.filter_map(|(_, sent)| Some(sent.outcall().mail()?.posted()?.id()));
            let awaited: BTreeSet<_> = awaited.collect();
            let held = reading.shard().keys();
            let here = mails.iter().filter(|(_, home)| held.contains(home));
            let ids = here.map(|(id, _)| *id);
            ids.filter(|id| !awaited.contains(id)).collect()
        });
        settled.await.map_err(|_| Error::Uncertain)
    }

    async fn tell(&self, sent: Sent, outcalled: Outcalled) -> Told {
        let of = (&*self.replica, self.space());
        hand(&self.client, of, (sent, outcalled), None).await
    }
}

#[cfg(test)]
mod tests {
    use super::{EVERY, SLOWEST, slower};

    #[test]
    fn a_courier_looks_less_often_the_longer_nothing_comes() {
        assert_eq!(slower(EVERY), EVERY.saturating_mul(2));
        let long = (0..10).fold(EVERY, |pause, _| slower(pause));
        assert_eq!(long, SLOWEST);
    }
}
