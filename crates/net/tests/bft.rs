//! BFT replicas over real QUIC connections on the loopback interface.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;
use std::io;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::{StreamExt as _, stream};
use oleaph_bft::dag::{Config, Keyring, Restart, Voter};
use oleaph_bft::{
    Certified, Change, ChangeCertificate, Committee, Directory, Disallowed, Domain, Epoch, Granted,
    Ingress, LIFETIME, Ledger, Listing, Nonce, Order, Pace, Peers, Rules, Setting, SignedIngress,
    Tenure, Terms, Undone, Vouchers,
};
use oleaph_client::{Call, Progress, Query, Reach as _, Reply, Request, Signer, Status, Time as _};
use oleaph_codec::Reader;
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_crypto::{Chain, Principal};
use oleaph_crypto::{KeyPurpose, NodeSecret, SigningKey, VoteSecret};
use oleaph_doors::senders::{Act, Senders};
use oleaph_letters::{Bag, Carried, Carrier, Coming, Mail};
use oleaph_net::{
    Asker, BftReplica, Birth, Endpoint, Logging, Quic, Replicas, Server, Steer, Steered, Store,
    Taken, Tidings, Wall, Wiring,
};
use oleaph_shard::{Shard, ShardId, ShardState, SpaceId, Split};
use oleaph_storage::{
    Abort, Barred, Command, Deadline, Decide, Decision, Draft, Face, FieldedState, KvState,
    Outcome, Prepare, Primary, Quota, RequestHead, Span, Stage, TxnId, Unreadable, Version,
    WriteBatch,
};
use tempfile::TempDir;
use tokio::sync::mpsc;

const LOOPBACK: &str = "127.0.0.1:0";

/// The shard the committee decides.
const SHARD: ShardId = ShardId::new(40);

/// The client's seed.
const CLIENT: u64 = 9;

/// How many guests' connections a node takes: more than any test opens that
/// does not mean to run out of them, as one closed counts until the node hears
/// of it.
const GUESTS: NonZeroU32 = NonZeroU32::new(8).unwrap();

fn secret(id: u64) -> NodeSecret {
    NodeSecret::from_seed([u8::try_from(id).unwrap(); 32])
}

/// The `nth` secret that node `id` draws to vote with.
fn drawn(id: u64, nth: u8) -> [u8; VoteSecret::LEN] {
    let mut bytes = [nth; VoteSecret::LEN];
    bytes[0] = u8::try_from(id).unwrap();
    bytes
}

/// The key node `id` votes with in the first epoch it sits in.
fn vote(id: u64) -> SigningKey {
    VoteSecret::draw(|bytes| {
        *bytes = drawn(id, 0);
        Ok::<_, io::Error>(())
    })
    .unwrap()
    .signing_key()
}

/// One node: its BFT replica, the Raft store it serves beside it, and its
/// server.
struct Node {
    replica: Arc<BftReplica>,
    /// The replicas it serves.
    replicas: Replicas,
    /// Where it hears of the shards its replica's splits make.
    born: mpsc::UnboundedReceiver<Birth>,
    server: Server,
    _store: Store,
}

/// The shard as its own registry: at a version as many as its keys are,
/// it lists itself and a split of its span in epoch 0 at `m` to shard 41,
/// decided by the same committee.
#[derive(Debug)]
struct Itself;

impl Directory for Itself {
    fn spans(&self, _here: ShardId) -> Vec<Span> {
        vec![Span::FULL]
    }

    fn list(&self, here: ShardId, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Listing, Disallowed> {
        let version = u64::try_from(entries.len()).map_err(Disallowed::new)?;
        let committee = committee_of(&FIRST);
        let vouchers = |shard| {
            Vouchers::new(
                Epoch::FIRST,
                committee.clone(),
                Domain::of(shard, &committee),
            )
        };
        let peers = Peers::none()
            .with(here, vouchers(here))
            .with(SPLIT, vouchers(SPLIT));
        let split = Split::new("m", SPLIT, oleaph_shard::Epoch::ZERO);
        Ok(Listing::new(version, peers, Granted::default()).splitting(split, Granted::default()))
    }
}

/// The shard a split of [`SHARD`] makes.
const SPLIT: ShardId = ShardId::new(41);

/// Nodes 1 to `last`, bound to the loopback interface, and where each
/// listens.
fn bind(last: u64) -> (BTreeMap<u64, Endpoint>, BTreeMap<NodeId, Peer>) {
    let endpoints: BTreeMap<u64, Endpoint> = (1..=last)
        .map(|id| {
            let endpoint =
                Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(id), BTreeMap::new()).unwrap();
            (id, endpoint)
        })
        .collect();
    let peers = endpoints
        .iter()
        .map(|(id, endpoint)| {
            let key = secret(*id).public_key(KeyPurpose::Transport);
            (
                NodeId::new(*id),
                Peer::new(endpoint.local_addr().unwrap(), key),
            )
        })
        .collect();
    (endpoints, peers)
}

/// The committee of nodes `ids`.
fn committee_of(ids: &[u64]) -> Committee {
    let voters = ids
        .iter()
        .map(|id| (NodeId::new(*id), vote(*id).verifying_key()))
        .collect();
    Committee::new(voters).unwrap()
}

/// How long a member waits for the leaders of a round.
const PACE: Pace = Pace::new(Duration::from_millis(500));

/// The first committee: nodes 1 to 4.
const FIRST: [u64; 4] = [1, 2, 3, 4];

/// Starts node `id` on `endpoint`, with the charter's committee
/// [`FIRST`] at `peers`.
fn start(dir: &TempDir, id: u64, endpoint: Endpoint, peers: &BTreeMap<NodeId, Peer>) -> Node {
    started(dir, id, (endpoint, |ledger| ledger), peers)
}

/// [`start`], where the replica's ledger is as `made` makes it.
fn started(
    dir: &TempDir,
    id: u64,
    (endpoint, made): (Endpoint, impl FnOnce(Ledger) -> Ledger),
    peers: &BTreeMap<NodeId, Peer>,
) -> Node {
    let committee = committee_of(&FIRST);
    let domain = Domain::of(SHARD, &committee);
    let charter: BTreeMap<NodeId, Peer> = peers
        .iter()
        .filter(|(node, _)| FIRST.contains(&node.get()))
        .map(|(node, peer)| (*node, peer.clone()))
        .collect();
    let node = NodeId::new(id);
    let home = dir.path().join(id.to_string());
    let state = ShardState::new(Shard::whole(SpaceId::DEFAULT, SHARD), KvState::default());
    let mut next = 0;
    let mut keyring = Keyring::open(&home.join("votes"), move |bytes| {
        let drawn = drawn(id, next);
        bytes
            .iter_mut()
            .zip(drawn)
            .for_each(|(byte, drawn)| *byte = drawn);
        next = next.wrapping_add(1);
        Ok(())
    })
    .unwrap();
    assert_eq!(keyring.upcoming().unwrap(), vote(id), "the first it draws");
    let vouchers = Vouchers::new(Epoch::FIRST, committee, domain);
    let config = Config::follower(node, vouchers.clone());
    // The shard follows itself as its registry, so that it splits as
    // its own keys say.
    let terms = Terms::first()
        .with(Setting::Peer(SHARD, SpaceId::DEFAULT, vouchers))
        .with(Setting::Follow(SHARD));
    let ledger = Ledger::new(state)
        .named("ledger")
        .on(terms)
        .listed(Arc::new(Itself));
    let options = oleaph_wal::Options::default();
    let bft = home.join("bft");
    let member = Restart::new(bft, &options, Voter::new(config, keyring), &made(ledger))
        .and_then(|restart| restart.member(PACE.rank()))
        .unwrap();
    let caller = secret(id).signing_key(KeyPurpose::Caller);
    let (births, born) = mpsc::unbounded_channel();
    let replica = Wiring::new(
        endpoint.transport(),
        SHARD,
        caller,
        Tidings::new(Arc::new(births)),
    )
    .unwrap()
    .start(member, charter, PACE);
    let replicas = Replicas::default();
    let taken = replicas.insert(SHARD, Arc::clone(&replica)).unwrap();
    assert_eq!(taken, Taken::New, "a replica of a shard it served none of");
    let raft = oleaph_raft::Member::new(node, secret(id)).at(endpoint.local_addr().unwrap());
    let store = Store::open(
        raft,
        &home,
        oleaph_raft::Settings::default(),
        endpoint.transport(),
    )
    .unwrap();
    let client = secret(CLIENT).public_key(KeyPurpose::Transport);
    let server = endpoint
        .with_clients(vec![client])
        .with_guests(Some(GUESTS))
        .with_bft(replicas.clone())
        .serve(store.inbox())
        .unwrap();
    Node {
        replica,
        replicas,
        born,
        server,
        _store: store,
    }
}

/// Starts four nodes whose replicas of [`SHARD`] make one committee.
fn committee(dir: &TempDir) -> BTreeMap<u64, Node> {
    let (endpoints, peers) = bind(4);
    let mut nodes = BTreeMap::new();
    for (id, endpoint) in endpoints {
        drop(nodes.insert(id, start(dir, id, endpoint, &peers)));
    }
    nodes
}

/// A read of an app of `space` that its caller signed the request for.
fn signed_query(space: &str) -> Query {
    query_at(Version::ZERO, space)
}

/// [`signed_query`] at version `at`.
fn query_at(at: Version, space: &str) -> Query {
    let key = secret(CLIENT).signing_key(KeyPurpose::Caller);
    let now = Wall::default().now();
    let expiry = Deadline::from_millis(now.millis().checked_add(60_000).unwrap());
    let target = format!("/{space}/shop/caller");
    let request = RequestHead::new(("GET", "node", &target), Vec::new(), expiry)
        .sign(b"", Chain::direct(key.verifying_key()), &key)
        .unwrap();
    let on = (space, &"shop".parse().unwrap());
    let call = oleaph_web::proven(request, b"", on, Face::Procedures).unwrap();
    Query::new(at, now, call).unwrap()
}

fn client() -> Quic {
    Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(CLIENT), BTreeMap::new())
        .unwrap()
        .transport()
}

/// Writes `key` through node `id`, as a client.
async fn put(client: &Quic, nodes: &BTreeMap<u64, Node>, id: u64, key: &str) {
    let peer = nodes[&id]
        .replica
        .members()
        .peer(NodeId::new(id))
        .cloned()
        .unwrap();
    let put = Request::Shard(
        SHARD,
        Call::Propose(Command::Kv(WriteBatch::new().put(key, "v"))),
    );
    // A runner busy with other tests can keep a committee that just
    // started from deciding within one ask; the put is the same again.
    let mut reply = client.reach(NodeId::new(id), &peer, &put).await;
    for _ in 0..PUT_TRIES {
        match reply {
            Err(ref error) if error.kind() == io::ErrorKind::TimedOut => {
                reply = client.reach(NodeId::new(id), &peer, &put).await;
            }
            Ok(_) | Err(_) => break,
        }
    }
    let reply = reply.unwrap();
    assert!(
        matches!(reply, Reply::Applied(Outcome::Committed(_))),
        "{reply:?}"
    );
}

/// Polls until every replica of `nodes` holds `key`.
async fn everywhere(nodes: &BTreeMap<u64, Node>, key: &str) {
    for node in nodes.values() {
        until(&node.replica, async || {
            node.replica
                .read(|state| state.kv().get(key.as_bytes()).unwrap().is_some())
                .await
                .unwrap()
        })
        .await;
    }
}

/// Waits until `check` holds, looking again each time the ledger of
/// `watched` moves: what `check` looks at moves only as it does.
async fn until(watched: &BftReplica, mut check: impl AsyncFnMut() -> bool) {
    loop {
        let moved = watched.moves();
        if check().await {
            return;
        }
        moved.await.unwrap();
    }
}

/// How long the test may take: a broken replica hangs instead of
/// failing. A view whose leader is down costs a timeout of a second or
/// two.
const TEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How many more times [`put`] asks after an ask timed out.
const PUT_TRIES: usize = 2;

/// Asks node `id`, as a client, to make `call` on [`SHARD`].
async fn ask(client: &Quic, nodes: &BTreeMap<u64, Node>, id: u64, call: Call) -> Reply {
    let peer = nodes[&id]
        .replica
        .members()
        .peer(NodeId::new(id))
        .cloned()
        .unwrap();
    client
        .reach(NodeId::new(id), &peer, &Request::Shard(SHARD, call))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ingress_a_client_signs_settles_alike_on_every_member() {
    tokio::time::timeout(TEST_TIMEOUT, signed())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn signed() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = committee(&dir);
    let client = client();
    let key = secret(CLIENT).signing_key(KeyPurpose::Caller);
    let command = Command::Kv(WriteBatch::new().put("signed", "v"))
        .encode()
        .unwrap()
        .payload()
        .to_vec();
    let expiry = nodes[&2].replica.now().after(LIFETIME);
    let sender = Principal::of(&key.verifying_key());
    let ingress = Ingress::new(expiry, Nonce::fresh(), sender, command);
    let status = Call::Status {
        ingress: *ingress.id().as_bytes(),
        expiry: expiry.get(),
    };
    assert_eq!(
        ask(&client, &nodes, 3, status.clone()).await,
        Reply::Status(Status::Pending),
        "not yet"
    );
    let watch = |within| Call::Watch {
        ingresses: vec![(*ingress.id().as_bytes(), expiry.get())],
        within,
    };
    assert_eq!(
        ask(&client, &nodes, 3, watch(Duration::from_millis(50))).await,
        Reply::Statuses(vec![Status::Pending]),
        "a watch that runs out tells it pending"
    );
    let watched = ask(&client, &nodes, 3, watch(Duration::from_secs(10)));
    let whom = nodes[&2].replica.addressee();
    let order = Order::Command(SignedIngress::sign(&key, &whom, ingress)).encode();
    let (submitted, watched) = tokio::join!(ask(&client, &nodes, 2, Call::Submit(order)), watched);
    let Reply::Status(settled @ Status::Applied(Outcome::Committed(_))) = submitted.clone() else {
        panic!("{submitted:?}");
    };
    assert_eq!(
        watched,
        Reply::Statuses(vec![settled]),
        "the watch on another member is told alike"
    );
    everywhere(&nodes, "signed").await;
    for id in FIRST {
        assert_eq!(
            ask(&client, &nodes, id, status.clone()).await,
            submitted,
            "member {id} tells alike"
        );
    }
    for (space, refused) in [("ledger", false), ("bank", true)] {
        let query = Call::Query(Box::new(signed_query(space)));
        let told = ask(&client, &nodes, 2, query).await;
        let unproven = matches!(&told, Reply::Failed(why) if why.contains("another call"));
        assert_eq!(unproven, refused, "{space}: {told:?}");
    }

    let garbled = ask(&client, &nodes, 1, Call::Submit(b"junk".to_vec())).await;
    assert!(matches!(garbled, Reply::Failed(_)), "{garbled:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_hands_in_what_it_signed_and_reads_what_the_rules_show() {
    tokio::time::timeout(TEST_TIMEOUT, hosted())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

/// Rules by which whoever says whom it speaks for reads a key, and writes.
#[derive(Debug)]
struct Welcome;

/// The key a guest reads under [`Welcome`].
const HERS: &str = "hers";

impl Rules for Welcome {
    fn read(
        &self,
        _kv: &FieldedState,
        _signed: (Principal, Deadline),
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        Ok(Command::decode(command).map_err(Disallowed::new)?)
    }

    fn shows(
        &self,
        _kv: &FieldedState,
        guest: Option<Principal>,
        spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        let shown = Span::only(HERS.as_bytes());
        if guest.is_some() && spans.iter().all(|span| *span == shown) {
            return Ok(());
        }
        Err(Disallowed::new("not hers").into())
    }
}

async fn hosted() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoints, peers) = bind(4);
    let ruled = |ledger: Ledger| ledger.ruled(Arc::new(Welcome));
    let nodes: BTreeMap<_, _> = endpoints
        .into_iter()
        .map(|(id, endpoint)| (id, started(&dir, id, (endpoint, ruled), &peers)))
        .collect();
    let guest = |id| {
        Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(id), BTreeMap::new())
            .unwrap()
            .transport()
    };
    let key = secret(CLIENT + 1).signing_key(KeyPurpose::Caller);
    let unallowed = Reply::Refused(Abort::Barred(Barred::Unallowed));
    let nobody = guest(CLIENT + 1);
    let unnamed = ask(&nobody, &nodes, 2, Call::Begin).await;
    assert_eq!(unnamed, unallowed, "who is it?");
    // She is another to the node, on another connection.
    let ann = nobody.clone().introduced(&Signer::key(key.clone()));

    let command = Command::Kv(WriteBatch::new().put(HERS, "v"));
    let command = command.encode().unwrap().payload().to_vec();
    let expiry = nodes[&2].replica.now().after(LIFETIME);
    let sender = Principal::of(&key.verifying_key());
    let order = |by: &SigningKey| {
        let ingress = Ingress::new(expiry, Nonce::fresh(), sender, command.clone());
        let whom = nodes[&2].replica.addressee();
        Call::Submit(Order::Command(SignedIngress::sign(by, &whom, ingress)).encode())
    };
    // The first is told with whom she speaks for, the next without.
    for _ in 0..2 {
        let settled = ask(&ann, &nodes, 2, order(&key)).await;
        assert!(
            matches!(
                settled,
                Reply::Status(Status::Applied(Outcome::Committed(_)))
            ),
            "{settled:?}"
        );
    }
    let latest = |of: &str| Call::Latest(vec![of.as_bytes().to_vec()], Quota::MOST);
    let read = ask(&ann, &nodes, 2, latest(HERS)).await;
    assert!(
        matches!(&read, Reply::Values(_, values) if *values == [Some(b"v".to_vec())]),
        "{read:?}"
    );
    let tally = |act| Senders::here().tally(act).all();
    assert_eq!(tally(Act::Request), 4, "one of nobody, and three of hers");
    assert_eq!(tally(Act::Failure), 0, "nobody lied yet");
    let forger = secret(CLIENT).signing_key(KeyPurpose::Caller);
    for refused in [
        order(&forger),
        Call::Submit(b"junk".to_vec()),
        latest("his"),
        Call::Procedures,
    ] {
        let told = ask(&ann, &nodes, 2, refused.clone()).await;
        assert_eq!(told, unallowed, "{refused:?}");
    }
    assert_eq!(tally(Act::Failure), 2, "the orders that are not hers");
    let peer = nodes[&2].replica.members().peer(NodeId::new(2)).cloned();
    let peer = peer.unwrap();
    let status = ann.reach(NodeId::new(2), &peer, &Request::Map).await;
    assert_eq!(status.unwrap(), unallowed, "a node's own affairs");

    // Two are here already: she, and who she was.
    let begin = Request::Shard(SHARD, Call::Begin);
    let more: Vec<_> = (2..GUESTS.get())
        .map(|at| guest(CLIENT + u64::from(at)))
        .collect();
    for other in &more {
        let taken = other.reach(NodeId::new(2), &peer, &begin).await;
        assert_eq!(taken.unwrap(), unallowed, "there is a seat left");
    }
    let one_more = guest(CLIENT + u64::from(GUESTS.get()));
    let late = one_more.reach(NodeId::new(2), &peer, &begin).await;
    assert!(late.is_err(), "{late:?}");
    let known = ask(&client(), &nodes, 2, latest("his")).await;
    assert!(matches!(known, Reply::Values(..)), "{known:?}");

    // Longer than any order.
    let long = Request::Shard(SHARD, Call::Submit(vec![0; 9 << 20]));
    let cut_off = ann.reach(NodeId::new(2), &peer, &long).await;
    assert!(cut_off.is_err(), "{cut_off:?}");
}

/// Has the nodes take letters to one another, as one that clients do not trust
/// does.
#[derive(Debug)]
struct Between {
    way: Quic,
    members: BTreeMap<NodeId, Peer>,
}

impl Carrier for Between {
    fn carry(&self, bag: Vec<u8>) -> Coming {
        let (way, members) = (self.way.clone(), self.members.clone());
        let letters: Vec<_> = Bag::decode(&bag).unwrap().deliveries().collect();
        Box::pin(stream::iter(letters).then(move |letter| {
            let (way, members) = (way.clone(), members.clone());
            async move {
                let to = |(_, peer): &(&NodeId, &Peer)| Principal::of(peer.key()) == *letter.to();
                let (node, peer) = members.iter().find(to).unwrap();
                let answer = way.pass_on(*node, peer, &letter.letter()).await?;
                Ok(Carried::Answered(answer).encode(letter.place()))
            }
        }))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn letters_ask_as_whoever_wrote_them_and_not_as_who_passes_them_on() {
    tokio::time::timeout(TEST_TIMEOUT, passed_on())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn passed_on() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoints, peers) = bind(4);
    let ruled = |ledger: Ledger| ledger.ruled(Arc::new(Welcome));
    let nodes: BTreeMap<_, _> = endpoints
        .into_iter()
        .map(|(id, endpoint)| (id, started(&dir, id, (endpoint, ruled), &peers)))
        .collect();
    for key in [HERS, "his"] {
        put(&client(), &nodes, 1, key).await;
        everywhere(&nodes, key).await;
    }
    // A client passes them on, which reads whatever it likes itself.
    let between = Between {
        way: client(),
        members: peers.clone(),
    };
    let between: Arc<dyn Carrier> = Arc::new(between);
    let by = |id, signer: &Signer| {
        let carrier = Arc::clone(&between);
        Mail::new(&secret(id), signer, (carrier, Wall::default())).unwrap()
    };
    let key = secret(CLIENT + 1).signing_key(KeyPurpose::Caller);
    let (known, guest) = (
        by(CLIENT, &Signer::key(key.clone())),
        by(CLIENT + 1, &Signer::key(key)),
    );
    let latest = |of: &str| {
        let call = Call::Latest(vec![of.as_bytes().to_vec()], Quota::MOST);
        Request::Shard(SHARD, call)
    };
    let (node, peer) = peers.iter().nth(2).unwrap();
    let unallowed = Reply::Refused(Abort::Barred(Barred::Unallowed));
    for (mail, of, shown) in [
        (&known, HERS, true),
        (&known, "his", true),
        (&guest, HERS, true),
        (&guest, "his", false),
    ] {
        let told = mail.reach(*node, peer, &latest(of)).await.unwrap();
        let held = [Some(b"v".to_vec())];
        let is_shown = matches!(&told, Reply::Values(_, values) if *values == held);
        assert!(
            if shown { is_shown } else { told == unallowed },
            "{of}: {told:?}"
        );
    }
}

/// Tells back whom who asks speaks for, and what they asked.
#[derive(Debug)]
struct Echo;

impl Logging for Echo {
    fn answer(
        self: Arc<Self>,
        asker: Asker,
        question: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Vec<u8>> + Send>> {
        let who = match asker {
            Asker::Client(_, chain) => chain.map(|chain| chain.sender().to_string()),
            Asker::Node | _ => None,
        };
        let who = who.unwrap_or_else(|| "no one".to_owned());
        Box::pin(std::future::ready([who.as_bytes(), &question].concat()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_asks_for_logs_as_whom_it_speaks_for() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = committee(&dir);
    let (id, node) = (NodeId::new(2), &nodes[&2]);
    let peer = node.replica.members().peer(id).cloned().unwrap();
    let guest = Endpoint::bind(
        LOOPBACK.parse().unwrap(),
        &secret(CLIENT + 1),
        BTreeMap::new(),
    );
    let nobody = guest.unwrap().transport();
    let key = secret(CLIENT + 1).signing_key(KeyPurpose::Caller);
    let ann = nobody.clone().introduced(&Signer::key(key.clone()));
    let unheard = ann.logs(id, &peer, b" asks").await;
    assert_eq!(unheard.unwrap(), b"", "it keeps none");

    node.server.log_with(Arc::new(Echo));
    let sender = Principal::of(&key.verifying_key()).to_string();
    let told = |answer: Vec<u8>| String::from_utf8(answer).unwrap();
    let hers = ann.logs(id, &peer, b" asks").await.unwrap();
    assert_eq!(told(hers), format!("{sender} asks"));
    let anyone = nobody.logs(id, &peer, b" asks").await.unwrap();
    assert_eq!(told(anyone), "no one asks");
    // Four bytes tell how long the word on whom it speaks for is: nothing.
    let most = nobody.logs(id, &peer, &vec![b'a'; (64 << 10) - 4]).await;
    assert_eq!(most.unwrap().len(), (64 << 10) + 2);
    let more = nobody.logs(id, &peer, &vec![b'a'; (64 << 10) - 3]).await;
    assert_eq!(more.unwrap(), b"", "too long to be answered");

    let itself = secret(CLIENT + 1).public_key(KeyPurpose::Transport);
    assert!(ann.holds(&itself));
    assert!(!ann.holds(&secret(1).public_key(KeyPurpose::Transport)));
}

/// A client inside a node asks it to run an app beside whatever else the
/// client does, such as asking another node the same, and for the rest at
/// once. On one thread nothing else runs until the asking waits.
#[tokio::test]
async fn a_call_of_an_app_keeps_no_one_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = committee(&dir);
    let id = NodeId::new(1);
    let near = nodes[&1].server.near(id);
    let peer = Peer::new(
        LOOPBACK.parse().unwrap(),
        secret(1).public_key(KeyPurpose::Transport),
    );
    let query = Call::Query(Box::new(signed_query("bank")));
    for (call, waits) in [(query, true), (Call::Procedures, false)] {
        let request = Request::Shard(SHARD, call);
        let mut asking = std::pin::pin!(near.reach(id, &peer, &request));
        let at_once = tokio::select! {
            biased;
            reply = &mut asking => Some(reply.unwrap()),
            () = std::future::ready(()) => None,
        };
        assert_eq!(at_once.is_none(), waits, "{at_once:?}");
        if waits {
            let told = asking.await.unwrap();
            let unproven = matches!(&told, Reply::Failed(why) if why.contains("another call"));
            assert!(unproven, "{told:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_proves_a_transaction_once_it_came_as_far_as_asked() {
    tokio::time::timeout(TEST_TIMEOUT, proves())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn proves() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = committee(&dir);
    let client = client();
    let id = TxnId::new(7);
    let stage = |reply| {
        if reply == Reply::Uncertified {
            return None;
        }
        let Reply::Certified(bytes) = reply else {
            panic!("{reply:?}");
        };
        let certified = Certified::decode(&mut Reader::new(&bytes)).unwrap();
        Some(certified.claimed_txn(id).unwrap().stage())
    };
    let txn = |progress| Call::Txn(id, progress);
    assert_eq!(
        stage(ask(&client, &nodes, 3, txn(Progress::Prepared)).await),
        None,
        "nothing to show for a while"
    );

    let mut draft = Draft::new(Version::ZERO);
    draft.put("a", "1");
    let part = draft.into_part(SpaceId::DEFAULT);
    let primary = Primary::new(SpaceId::DEFAULT, "a");
    let deadline = Deadline::MAX;
    let prepare = Prepare::alone(id, primary.clone(), deadline, part).unwrap();
    let prepare = Call::Propose(Command::Prepare(prepare));
    // Asked before it is prepared, a member answers once it is; so does
    // the same call as one that asks for a proof.
    let asked = Call::Certified(Box::new(txn(Progress::Prepared)));
    let (prepared, shown) = tokio::join!(ask(&client, &nodes, 2, prepare), async {
        loop {
            let shown = stage(ask(&client, &nodes, 3, asked.clone()).await);
            if shown.is_some() {
                return shown;
            }
        }
    });
    assert!(
        matches!(prepared, Reply::Applied(Outcome::Prepared { .. })),
        "{prepared:?}"
    );
    assert!(matches!(shown, Some(Stage::Prepared { .. })), "{shown:?}");
    assert_eq!(
        stage(ask(&client, &nodes, 3, txn(Progress::Decided)).await),
        None,
        "it is not decided"
    );

    let abort = Decide::new(id, primary, deadline, Decision::Abort);
    let decide = |proofs| Call::Grounded(Box::new(Command::Decide(abort.clone())), proofs);
    let garbled = ask(&client, &nodes, 2, decide(vec![b"junk".to_vec()])).await;
    assert!(matches!(garbled, Reply::Failed(_)), "{garbled:?}");
    // The member signs it, for a client that does not: an abort at the
    // primary stands on no grounds.
    let aborted = ask(&client, &nodes, 2, decide(Vec::new())).await;
    assert!(
        matches!(aborted, Reply::Applied(Outcome::Aborted(_))),
        "{aborted:?}"
    );
    let decided = stage(ask(&client, &nodes, 3, txn(Progress::Decided)).await);
    assert!(
        matches!(decided, Some(Stage::Decided { .. })),
        "{decided:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_lets_the_version_a_query_reads_come_for_a_while() {
    tokio::time::timeout(TEST_TIMEOUT, waits())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn waits() {
    let dir = tempfile::tempdir().unwrap();
    let nodes = committee(&dir);
    let client = client();
    put(&client, &nodes, 2, "a").await;
    everywhere(&nodes, "a").await;
    let Reply::Begun { at, .. } = ask(&client, &nodes, 3, Call::Begin).await else {
        panic!("a member tells where it stands");
    };
    let next = Version::new(at.get().checked_add(1).unwrap());
    let query = Call::Query(Box::new(query_at(next, "ledger")));
    let ahead = Unreadable::Ahead {
        at: next,
        newest: Version::ZERO,
    };
    assert_eq!(
        ask(&client, &nodes, 3, query.clone()).await,
        Reply::Refused(Abort::Unreadable(ahead)),
        "it does not come"
    );
    // The wait began before the write: the version comes meanwhile.
    let (told, ()) = tokio::join!(
        async {
            loop {
                let told = ask(&client, &nodes, 3, query.clone()).await;
                if !matches!(told, Reply::Refused(Abort::Unreadable(_))) {
                    return told;
                }
            }
        },
        put(&client, &nodes, 2, "b")
    );
    // The committee has no such app installed, which it tells once it reads.
    let Reply::Applied(Outcome::Aborted(why)) = told else {
        panic!("{told:?}");
    };
    assert_eq!(why, Abort::Uninstalled, "it reads there");
    // A request signed for another space asks nothing of this one.
    let elsewhere = Call::Query(Box::new(query_at(at, "elsewhere")));
    let refused = ask(&client, &nodes, 3, elsewhere).await;
    assert!(matches!(refused, Reply::Failed(_)), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replica_that_is_removed_ends_once_nobody_holds_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut nodes = committee(&dir);
    let Node {
        replica,
        replicas,
        server: _server,
        born: _born,
        _store,
    } = nodes.remove(&1).unwrap();
    let left = replicas.remove(SHARD).unwrap();
    assert!(replicas.get(SHARD).is_none(), "served no more");
    assert!(replicas.remove(SHARD).is_none(), "nor removed again");
    assert!(Weak::ptr_eq(&left, &Arc::downgrade(&replica)), "that one");
    drop(replica);
    let ended = async {
        while left.strong_count() > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(TEST_TIMEOUT, ended).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_committee_decides_over_quic_with_a_member_down() {
    tokio::time::timeout(TEST_TIMEOUT, decides())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn decides() {
    let dir = tempfile::tempdir().unwrap();
    let mut nodes = committee(&dir);
    let client = client();
    put(&client, &nodes, 2, "a").await;
    everywhere(&nodes, "a").await;

    // One of four may fail: the other three go on deciding.
    drop(nodes.remove(&4));
    put(&client, &nodes, 1, "b").await;
    everywhere(&nodes, "b").await;

    // A shard no replica here holds has none to answer.
    let peer = nodes[&1]
        .replica
        .members()
        .peer(NodeId::new(1))
        .cloned()
        .unwrap();
    let elsewhere = Request::Shard(ShardId::new(41), Call::Begin);
    let reply = client
        .reach(NodeId::new(1), &peer, &elsewhere)
        .await
        .unwrap();
    assert!(matches!(reply, Reply::NoReplica), "{reply:?}");

    // Who is not of its cluster learns that a node runs, and no more.
    let looked = client.steer(NodeId::new(1), &peer, &Steer::Look).await;
    let looked = looked.unwrap();
    assert!(matches!(looked, Steered::Failed(_)), "{looked:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_newcomer_joins_the_next_committee_over_quic() {
    tokio::time::timeout(TEST_TIMEOUT, joins())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn joins() {
    let dir = tempfile::tempdir().unwrap();
    let (mut endpoints, peers) = bind(5);
    let newcomer = endpoints.remove(&5).unwrap();
    let mut nodes = BTreeMap::new();
    for (id, endpoint) in endpoints {
        drop(nodes.insert(id, start(&dir, id, endpoint, &peers)));
    }
    let client = client();
    put(&client, &nodes, 2, "a").await;

    // The committee lets 4 go and takes 5 in, which it names with where
    // 5 listens.
    let next = [1, 2, 3, 5];
    let change = Change::new(
        Epoch::new(1),
        committee_of(&next),
        peers
            .iter()
            .filter(|(node, _)| next.contains(&node.get()))
            .map(|(node, peer)| (*node, peer.clone()))
            .collect(),
    )
    .unwrap();
    // Those that stay go on under other keys, which they post first: one
    // that does has the others do so.
    let first = &nodes[&1].replica;
    first.renew(Tenure::Next).await.unwrap();
    for id in 1..=3 {
        // Each hears of the posts as its own ledger moves.
        let replica = &nodes[&id].replica;
        until(replica, async || {
            let renewed = replica.renewed(&change).unwrap();
            let fresh = |member: u64| {
                renewed.committee().key(NodeId::new(member)) != Some(&vote(member).verifying_key())
            };
            (1..=3).all(fresh)
        })
        .await;
    }
    let change = first.renewed(&change).unwrap();
    let endorsements: Vec<_> = (1..=3)
        .map(|id| nodes[&id].replica.endorse(&change).unwrap())
        .collect();
    let certificate = ChangeCertificate::new(change, endorsements);
    let epoch = nodes[&1].replica.change(certificate).await.unwrap();
    assert_eq!(epoch, Epoch::new(1), "the next epoch");
    drop(nodes.remove(&4));

    // Started with the charter alone, 5 is shown the change, reaches the
    // new committee, and decides with it.
    drop(nodes.insert(5, start(&dir, 5, newcomer, &peers)));
    let joining = &nodes[&5].replica;
    until(joining, async || joining.epoch() == Epoch::new(1)).await;
    everywhere(&nodes, "a").await;
    put(&client, &nodes, 5, "c").await;
    everywhere(&nodes, "c").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_member_hears_of_the_shard_a_split_made() {
    tokio::time::timeout(TEST_TIMEOUT, splits())
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

async fn splits() {
    let dir = tempfile::tempdir().unwrap();
    let mut nodes = committee(&dir);
    let client = client();
    put(&client, &nodes, 1, "z").await;
    everywhere(&nodes, "z").await;
    let first = &nodes[&1].replica;
    until(first, async || first.listed(&[Span::FULL.into()]).is_some()).await;
    let listed = first.listed(&[Span::FULL.into()]).unwrap();
    let version = nodes[&1].replica.list(&listed).await.unwrap();
    assert_eq!(version, 1, "one key");
    for (id, node) in &mut nodes {
        let taken = node
            .replicas
            .insert(SHARD, Arc::clone(&node.replica))
            .unwrap();
        assert_eq!(taken, Taken::Held, "member {id} serves one already");
        assert_eq!(
            node.replicas.all().keys().collect::<Vec<_>>(),
            [&SHARD],
            "member {id}"
        );
        let birth = node.born.recv().await.unwrap();
        assert_eq!(birth.from(), SHARD, "member {id}");
        assert_eq!(birth.parted().shard(), SPLIT, "member {id}");
        assert!(birth.parted().vouchers().is_some(), "member {id}");
        birth.parted().tell(oleaph_bft::Fate::Kept);
    }
}
