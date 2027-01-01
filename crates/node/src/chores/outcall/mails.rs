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
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{AnyMedium, Deadline, KvStateOn, MailId, OutcallId, Outcalled, Sent};
use tokio::sync::watch;

use super::{EVERY, hand};

/// How long a courier waits at most between two looks for answers.
const SLOWEST: Duration = Duration::from_secs(1);

/// The outcalls that are mails to a daemon.
type Mails = BTreeSet<OutcallId>;

/// The couriers of the shards this node leads.
#[derive(Debug, Default)]
pub(super) struct Couriers(BTreeMap<(ShardId, DaemonName), Carrying>);

/// A courier at work, which stops after its round once this is dropped: it
/// hears no more of the mails its shard awaits answers to.
#[derive(Debug)]
struct Carrying(watch::Sender<Mails>);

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

/// Which of `mails`, each with the key its handler is at, the `shard` whose
/// keys are `kv` awaits no answers to, though it would if anybody did.
fn settled(
    (shard, kv): (&Shard, &KvStateOn<AnyMedium>),
    mails: &[(MailId, Vec<u8>)],
) -> Vec<MailId> {
    let numbered = |sent: &Sent| Some(sent.outcall().mail()?.posted()?.id());
    let awaited = kv.outbox().filter_map(|(_, sent)| numbered(sent));
    let awaited: BTreeSet<_> = awaited.collect();
    let here = mails.iter().filter(|(_, home)| shard.keys().contains(home));
    let ids = here.map(|(id, _)| *id);
    ids.filter(|id| !awaited.contains(id)).collect()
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
        let _detached = tokio::spawn(carry(
            Arc::clone(client),
            Courier::new(mailbox, post),
            awaited,
        ));
        Self(mails)
    }

    /// Tells the courier of the `mails` its shard awaits answers to, if they
    /// changed.
    fn awaits(&self, mails: Mails) {
        let _changed = self.0.send_if_modified(|known| {
            let changed = *known != mails;
            *known = mails;
            changed
        });
    }
}

/// Has `courier` carry the mails that `awaited` tells of, until nobody tells
/// more.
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
        let settled = self
            .replica
            .read(|reading| settled((reading.shard(), reading.kv()), mails));
        settled.await.map_err(|_| Error::Uncertain)
    }

    async fn firm(&self) -> Result<(), Error> {
        self.replica.firm().await.map_err(|_| Error::Uncertain)
    }

    async fn tell(&self, sent: Sent, outcalled: Outcalled) -> Told {
        let of = (&*self.replica, self.space());
        hand(&self.client, of, (sent, outcalled), None).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::firm;
    use super::*;

    #[test]
    #[cfg(feature = "wasm")]
    fn a_shard_awaits_answers_to_the_mails_that_got_none() {
        use oleaph_shard::{Epoch, ShardState};
        use oleaph_storage::{
            Call, Command, End, Install, KvState, Language, Outcome, Span, Sure as _, Unanswered,
            Version, interpret_with,
        };
        /// An app whose procedure `mail` asks something of a daemon.
        const SHOP: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../procedures/wasm/tests/guest.wasm"
        ));

        let wasm = Arc::new(oleaph_wasm::Wasm::new(oleaph_wasm::Limits::default()).unwrap());
        let _already = interpret_with(Language::Wasm, wasm);
        let mut kv = KvState::default();
        let shop = Install::App {
            app: "shop".parse().unwrap(),
            body: SHOP.to_vec(),
        };
        let _installed = kv.apply(Version::new(1), Command::Install(shop)).sure();
        for (version, daemon) in [(2, "bot"), (3, "clerk"), (4, "bot")] {
            let args = [daemon, "/", ""].map(|arg| arg.as_bytes().to_vec());
            let call = Call::app(
                "shop".parse().unwrap(),
                b"mail".to_vec(),
                vec![b"a".to_vec()],
                args.into(),
            );
            let asked = kv.apply(Version::new(version), Command::Call(call)).sure();
            assert!(matches!(asked, Outcome::Called { .. }), "{asked:?}");
        }
        let of_clerk = OutcallId::new(Version::new(3), 0);
        let given_up = Command::Outcalled(Outcalled::new(of_clerk, Err(Unanswered::GivenUp)));
        let numbers = kv.outbox().map(|(_, sent)| {
            let posted = sent.outcall().mail().unwrap().posted().unwrap();
            (posted.id(), b"app/shop/a".to_vec())
        });
        let numbers: Vec<_> = numbers.collect();
        let _answered = kv.apply(Version::new(5), given_up).sure();
        let shard = Shard::whole(SpaceId::DEFAULT, ShardId::FIRST);
        let state = ShardState::new(shard, kv).into_medium();
        let of_bot = [2, 4].map(|version| OutcallId::new(Version::new(version), 0));
        let expected = [
            ("bot".parse().unwrap(), Mails::from(of_bot)),
            ("clerk".parse().unwrap(), Mails::new()),
        ];
        assert_eq!(mails(state.kv()), BTreeMap::from(expected));

        let (id, _) = numbers[1];
        assert_eq!(settled((state.shard(), state.kv()), &numbers), [id]);
        let span = Span::new("b", End::Unbounded).unwrap();
        let other = Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO);
        let elsewhere = settled((&other, state.kv()), &numbers);
        assert_eq!(elsewhere, [], "another shard knows");
    }

    #[tokio::test]
    async fn an_outbox_is_asked_of_the_shard_as_it_stands() {
        use oleaph_crypto::NodeSecret;
        use oleaph_net::{Endpoint, Store};
        use oleaph_raft::{Member, NodeId, Settings};
        use oleaph_storage::WriteBatch;

        let me = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let any = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(any, me.secret(), BTreeMap::new()).unwrap();
        let peer = me.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let located = me.at(peer.addr());
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();
        let members = BTreeMap::from([(NodeId::new(1), peer)]);
        store.found(members.clone()).unwrap();
        let replica = store.inbox().replica(ShardId::FIRST).unwrap();
        let near = server.near(NodeId::new(1));
        let client = Client::new(near, Wall::default(), members, 1);
        let post = Post {
            replica: Arc::clone(&replica),
            client: Arc::new(client),
        };

        let mail = MailId::from([7; MailId::LEN]);
        let asked = [(mail, b"app/shop/a".to_vec())];
        let mut change = replica.changes();
        let mut settled = post.settled(&asked).await;
        while settled.is_err() {
            change.await.unwrap();
            change = replica.changes();
            settled = post.settled(&asked).await;
        }
        assert_eq!(settled, Ok(vec![mail]), "it awaits no answer to it");

        // What goes to other shards waits for a tick on the disks.
        let applied = || replica.status().applied();
        let before = applied();
        assert_eq!(post.firm().await, Ok(()));
        assert!(applied() > before, "{before:?}");
        assert!(firm(Arc::clone(&replica)).await.is_some());
        let more = WriteBatch::new().put(b"k".to_vec(), b"v".to_vec());
        let _written = replica.write(more).await.unwrap();
        store.shutdown().unwrap();
        assert_eq!(post.firm().await, Err(Error::Uncertain));
        assert!(firm(replica).await.is_none(), "nothing is sent");
    }

    #[test]
    fn a_courier_is_told_of_the_mails_once() {
        let (telling, mut told) = watch::channel(Mails::new());
        let carrying = Carrying(telling);
        carrying.awaits(Mails::new());
        assert!(!told.has_changed().unwrap(), "none still");
        let one = Mails::from([OutcallId::new(oleaph_storage::Version::new(1), 0)]);
        carrying.awaits(one.clone());
        assert!(told.has_changed().unwrap());
        assert_eq!(*told.borrow_and_update(), one);
        carrying.awaits(one);
        assert!(!told.has_changed().unwrap(), "the same");
    }

    #[test]
    fn a_courier_looks_less_often_the_longer_nothing_comes() {
        assert_eq!(slower(EVERY), EVERY.saturating_mul(2));
        let long = (0..10).fold(EVERY, |pause, _| slower(pause));
        assert_eq!(long, SLOWEST);
    }
}
