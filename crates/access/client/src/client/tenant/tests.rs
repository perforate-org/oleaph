//! Namespaces that share a shard, through a client: a directory and a shard,
//! each a ledger that four members keep alike.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_bft::{
    Claim, Epoch, IngressId, Ledger, Listed as Proofs, Onward, Order, Presence, Setting, Shared,
    SignedIngress, Tenant, Terms, Time as Moment,
};
use oleaph_codec::Order as Way;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Algorithm, Principal, SigningKey};
use oleaph_meta::NamespaceName;
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::{Ask, Tenants};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{Deadline, KvState, Limit, Span, Version, Window, WriteBatch};
use parking_lot::Mutex;

use super::{Home, Lodges, Lodging, MOST_STEPS, Unopened};
use crate::proved::fixture::{self, ATTESTED, certified, certified_by, encoded, vouchers};
use crate::remote::{Call, Reach, Reply, Request};
use crate::signed::Signer;
use crate::terms::{claim, status, told};
use crate::{Client, Coordinator, Direct, Error, Shards as _, Time, Transacted, Unresolved};

const DIRECTORY: ShardId = ShardId::new(90);
const EAST: ShardId = ShardId::new(91);

/// A directory and a shard it places namespaces on, whose members are nodes
/// 1 to 4 each.
#[derive(Debug)]
struct Town {
    ledgers: Mutex<BTreeMap<ShardId, Ledger>>,
    /// How many calls on the shard are lost before one reaches it.
    lost: AtomicU32,
}

/// The network: the town, as anyone reaches it.
#[derive(Debug, Clone)]
struct Roads(Arc<Town>);

impl Town {
    fn new() -> Arc<Self> {
        let rules = Tenants::new([principal(&key(98))]);
        let directory = ledger(DIRECTORY, EAST).ruled(Arc::new(rules));
        let east = ledger(EAST, DIRECTORY).ruled(Arc::new(Shared::new(DIRECTORY)));
        let town = Self {
            ledgers: Mutex::new(BTreeMap::from([(DIRECTORY, directory), (EAST, east)])),
            lost: AtomicU32::new(0),
        };
        let share = Ask::Share(EAST).to_bytes().unwrap();
        let ingress = oleaph_bft::Ingress::new(
            ATTESTED.after(Duration::from_secs(60)),
            oleaph_bft::Nonce::new([7; 16]),
            principal(&key(98)),
            share,
        );
        let at = Shard::whole(NamespaceId::DEFAULT, DIRECTORY);
        let signed = SignedIngress::sign(&key(98), &at, ingress);
        let shared = town.settle(DIRECTORY, &Order::Command(signed).encode());
        assert!(
            matches!(&shared[..], [crate::Status::Applied(_)]),
            "{shared:?}"
        );
        Arc::new(town)
    }

    /// Has the committee of `shard` decide `order`: what became of each of
    /// its ingresses.
    fn settle(&self, shard: ShardId, order: &[u8]) -> Vec<crate::Status> {
        let settled = self
            .ledgers
            .lock()
            .get_mut(&shard)
            .unwrap()
            .advance(ATTESTED, [order], &vouchers())
            .unwrap();
        settled.into_iter().map(told).collect()
    }

    /// What became in `ledger` of an ingress, by its id and its expiry.
    fn became(ledger: &Ledger, (ingress, expiry): &([u8; 32], u64)) -> crate::Status {
        status(ledger.status(IngressId::new(*ingress), Moment::new(*expiry)))
    }

    /// What `ledger` answers `call`.
    fn answer(ledger: &Ledger, call: &Call) -> Reply {
        match call {
            Call::Certified(call) => claim(call).map_or(Reply::Uncertified, |claim| {
                Reply::Certified(encoded(&certified(ledger, &claim, ATTESTED)))
            }),
            Call::Listed(spans) => {
                // Another shard acts on them: it takes a quorum's word.
                let proof =
                    |span: &Span| certified_by(3, ledger, &Claim::Keys(span.clone()), ATTESTED);
                let mut bytes = Vec::new();
                let proofs = Proofs::new(spans.iter().map(proof).collect()).unwrap();
                proofs.encode(&mut bytes).unwrap();
                Reply::Listed(bytes)
            }
            Call::Status { ingress, expiry } => {
                Reply::Status(Self::became(ledger, &(*ingress, *expiry)))
            }
            Call::Watch { ingresses, .. } => {
                let became = ingresses.iter().map(|asked| Self::became(ledger, asked));
                Reply::Statuses(became.collect())
            }
            other @ (Call::Begin
            | Call::Get { .. }
            | Call::Latest(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Propose(_)
            | Call::Submit(_)
            | Call::Txn(..)
            | Call::Deliver(..)
            | Call::Grounded(..)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Parcel { .. }
            | Call::Search(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Query(_)
            | Call::Face(_)
            | Call::Readiness(_)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Hold(_)
            | Call::Chunk(_)
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. }) => Reply::Failed(format!("not asked here: {other:?}")),
        }
    }
}

/// What `node` answers that is asked what came after the first epoch:
/// nothing, and that it sits there.
fn sits(node: NodeId) -> io::Result<Reply> {
    let key = fixture::key(u8::try_from(node.get()).map_err(io::Error::other)?);
    let word = Presence::sign(&key, fixture::DOMAIN, ATTESTED);
    let onward = Onward::new(Vec::new(), Some(word));
    Ok(Reply::Successions(onward.encode()?))
}

impl Reach for Roads {
    async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
        let Request::Shard(shard, call) = request else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        if matches!(call, Call::Successions(_)) {
            return sits(node);
        }
        let one_less = |left: u32| left.checked_sub(1);
        if *shard == EAST
            && self
                .0
                .lost
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, one_less)
                .is_ok()
        {
            return Err(io::ErrorKind::NotConnected.into());
        }
        if let Call::Submit(order) = call {
            let mut settled = self.0.settle(*shard, order);
            let alone = matches!(
                Order::decode(order),
                Ok(Order::Command(_) | Order::Grounded(..))
            );
            return Ok(if alone {
                Reply::Status(settled.remove(0))
            } else {
                Reply::Statuses(settled)
            });
        }
        let reply = self
            .0
            .ledgers
            .lock()
            .get(shard)
            .map(|ledger| Town::answer(ledger, call));
        Ok(reply.ok_or(io::ErrorKind::NotFound)?)
    }
}

/// A clock that stands where the members attested what they hold.
#[derive(Debug)]
struct Noon;

impl Time for Noon {
    fn now(&self) -> Deadline {
        Deadline::new(ATTESTED.get().checked_div(1_000_000).unwrap())
    }

    async fn pause(&self, _length: Duration) {}

    async fn within<F>(&self, _limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        Some(future.await)
    }
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32])
}

fn principal(key: &SigningKey) -> Principal {
    Principal::of(&key.verifying_key())
}

/// The ledger of `shard`, which believes the committee of `peer`.
fn ledger(shard: ShardId, peer: ShardId) -> Ledger {
    let terms = Terms::first()
        .with(Setting::Prove)
        .with(Setting::Peer(peer, vouchers()));
    let whole = Shard::whole(NamespaceId::DEFAULT, shard);
    Ledger::new(ShardState::new(whole, KvState::default())).on(terms)
}

/// Where either shard stands.
fn standing() -> Standing {
    let peers = (1..=4_u8).map(|id| {
        let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000);
        let peer = Peer::new(addr, key(id).verifying_key());
        (NodeId::new(u64::from(id)), peer)
    });
    Standing::new(Epoch::FIRST, vouchers(), peers.collect())
}

/// A client of `town` that signs as `seed`'s key, given both charters.
fn client(town: &Arc<Town>, seed: u8) -> Client<Roads, Noon> {
    Client::new(
        Roads(Arc::clone(town)),
        Noon,
        BTreeMap::new(),
        u64::from(seed),
    )
    .listing(DIRECTORY, standing())
    .sharing(EAST, standing())
    .signing(Signer::key(key(seed)))
}

/// What `future` comes to, which waits at most for the writes made at the
/// same moment.
fn ready<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let polled = std::iter::repeat_with(|| future.as_mut().now_or_never());
    polled.take(100).flatten().next().expect("nothing waits")
}

fn name(name: &str) -> NamespaceName {
    name.parse().unwrap()
}

fn get(client: &Client<Roads, Noon>, namespace: NamespaceId, key: &[u8]) -> Option<Vec<u8>> {
    ready(Direct::new(client).get(namespace, key)).unwrap()
}

fn put(
    client: &Client<Roads, Noon>,
    namespace: NamespaceId,
    key: &str,
    value: &str,
) -> Result<(), Error> {
    let batch = WriteBatch::new().put(key, value);
    ready(Direct::new(client).write(namespace, batch)).map(drop)
}

#[test]
fn a_namespace_is_written_and_read_as_soon_as_it_is_open() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = ready(ann.open(&name("shop"))).unwrap();
    let game = ready(bob.open(&name("game"))).unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    put(&bob, game, "a", "axe").unwrap();
    put(&bob, game, "b", "bow").unwrap();
    assert_eq!(get(&ann, shop, b"a"), Some(b"apple".to_vec()), "its own");
    assert_eq!(get(&bob, game, b"a"), Some(b"axe".to_vec()), "the other's");
    assert_eq!(get(&ann, shop, b"b"), None, "nothing of the other's");
    let all = ready(Direct::new(&bob).range(game, &Span::FULL)).unwrap();
    let kept = [("a", "axe"), ("b", "bow")];
    let kept = kept.map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()));
    assert_eq!(all, kept, "its keys, as it named them, and no more");
}

#[test]
fn a_window_ends_where_the_namespace_s_own_keys_fill_it() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = ready(ann.open(&name("shop"))).unwrap();
    let kept = ["a", "b", "c", "d"].map(|key| (key.as_bytes().to_vec(), b"v".to_vec()));
    for (key, _) in &kept {
        put(&ann, shop, std::str::from_utf8(key).unwrap(), "v").unwrap();
    }
    let read = |order, limit| {
        let window = Window::new(Span::FULL, order, limit);
        ready(Direct::new(&ann).window(shop, &window)).unwrap()
    };
    let backward: Vec<_> = kept.iter().rev().cloned().collect();
    // An entry takes two bytes, and more on the shard.
    for (limit, many) in [
        (Limit::bytes(1), 1),
        (Limit::bytes(5), 3),
        (Limit::bytes(6), 3),
        (Limit::bytes(9), 4),
        (Limit::entries(2), 2),
        (Limit::entries(3).within(4), 2),
        (Limit::NONE, 4),
    ] {
        assert_eq!(read(Way::Ascending, limit), kept[..many], "{limit:?}");
        assert_eq!(read(Way::Descending, limit), backward[..many], "{limit:?}");
    }
}

#[test]
fn a_shard_is_asked_on_only_where_it_stopped_too_soon() {
    let tenant = Tenant::new(1);
    let held = ["a", "b", "c"].map(|key| (tenant.key(key.as_bytes()), b"v".to_vec()));
    // How often the shard is asked for a window that ends at `limit`, when
    // it answers each time with as many of the keys as it counts within it.
    let asks = |limit| {
        let asked = Mutex::new(0_usize);
        let shard = |call: Call| {
            let Call::Scan { window, .. } = call else {
                panic!("{call:?}");
            };
            *asked.lock() += 1;
            let mut page = held.to_vec();
            page.retain(|(key, _)| window.span().contains(key));
            page.truncate(window.full(&page).unwrap_or(page.len()));
            std::future::ready(Some(Reply::Entries(page)))
        };
        let scan = Call::Scan {
            at: Version::new(1),
            window: Window::new(Span::FULL, Way::Ascending, limit),
        };
        let own = Shard::whole(NamespaceId::DEFAULT, EAST);
        let _read = ready(Home::new(tenant, EAST).call(own, scan, shard)).unwrap();
        asked.into_inner()
    };
    assert_eq!(
        asks(Limit::entries(2)),
        1,
        "it holds more than was asked for"
    );
    assert_eq!(asks(Limit::NONE), 1, "it holds no more");
    assert_eq!(asks(Limit::bytes(3)), 2, "it counted the prefix too");
}

#[test]
fn a_client_finds_a_namespace_by_its_name_alone() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = ready(ann.open(&name("shop"))).unwrap();
    put(&ann, shop, "a", "apple").unwrap();

    let later = client(&town, 1);
    let found = ready(later.resolve(&name("shop"))).unwrap();
    assert_eq!(get(&later, found, b"a"), Some(b"apple".to_vec()), "there");
    assert_eq!(ready(later.learn_named(&name("shop"))), Some(found), "same");
    assert_eq!(later.usable(&name("shop")), Some(found), "vouched for");
    let other = ready(later.open(&name("stall"))).unwrap();
    assert_ne!(other, found, "each under an id of its own");
    assert_eq!(get(&later, other, b"a"), None, "and keys of its own");
    assert_eq!(
        ready(later.learn_named(&name("nowhere"))),
        None,
        "no one's name"
    );
    assert!(
        ready(ann.open(&name("shop"))).is_ok_and(|again| again == shop),
        "opened before"
    );
}

#[test]
fn a_client_without_the_shard_s_charter_reads_nothing_there() {
    let town = Town::new();
    let _shop = ready(client(&town, 1).open(&name("shop"))).unwrap();
    let astray = Client::new(Roads(town), Noon, BTreeMap::new(), 9).listing(DIRECTORY, standing());
    let found = ready(astray.resolve(&name("shop")));
    assert_eq!(found, Err(Unresolved::Unanchored), "no one to believe");
    let opened = ready(astray.open(&name("mine")));
    assert_eq!(opened, Err(Unopened::Unsigned), "nor whose it would be");
}

#[test]
fn a_namespace_is_its_owner_s_alone() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = ready(ann.open(&name("shop"))).unwrap();
    assert_eq!(
        ready(bob.open(&name("shop"))),
        Err(Unopened::Taken),
        "the name"
    );
    let seen = ready(bob.resolve(&name("shop"))).unwrap();
    assert!(put(&bob, seen, "a", "ash").is_err(), "nor written to");
    assert_eq!(ready(bob.erase(&name("shop"))), Err(Unopened::Taken));
    assert_eq!(get(&ann, shop, b"a"), None, "as it was");
}

#[test]
fn an_erased_namespace_goes_by_its_name_no_more() {
    let town = Town::new();
    let ann = client(&town, 1);
    assert_eq!(ready(ann.erase(&name("shop"))), Err(Unopened::Unnamed));
    let _shop = ready(ann.open(&name("shop"))).unwrap();
    assert_eq!(ready(ann.erase(&name("shop"))), Ok(()));
    assert_eq!(ready(ann.erase(&name("shop"))), Ok(()), "asked before");
    let later = client(&town, 1);
    let found = ready(Lodging::new(&later).lodged(&name("shop")));
    assert_eq!(found, Ok(None), "gone");
    // What opens the next brings the shard the errand before its own.
    let next = ready(later.open(&name("stall"))).unwrap();
    put(&later, next, "a", "ale").unwrap();
    assert_eq!(get(&later, next, b"a"), Some(b"ale".to_vec()));
}

#[test]
fn a_namespace_its_shard_did_not_open_yet_is_told_pending() {
    let town = Town::new();
    let ann = client(&town, 1);
    town.lost.store(u32::MAX, Ordering::Relaxed);
    let opened = ready(ann.open(&name("shop")));
    assert_eq!(opened, Err(Unopened::Pending), "listed, and no more");
    let left = town.lost.swap(0, Ordering::Relaxed);
    let asked = usize::try_from(u32::MAX - left).unwrap();
    // Far fewer than in as many rounds as it brings errands.
    assert!(
        (1..8 * MOST_STEPS).contains(&asked),
        "gave up after {asked}"
    );
    assert!(ready(ann.open(&name("shop"))).is_ok(), "asked again");
}

#[test]
fn a_client_waits_for_the_shard_to_open_its_namespace() {
    let town = Town::new();
    let ann = client(&town, 1);
    town.lost.store(16, Ordering::Relaxed);
    let shop = ready(ann.open(&name("shop"))).unwrap();
    assert_eq!(
        town.lost.load(Ordering::Relaxed),
        0,
        "asked until it was heard"
    );
    put(&ann, shop, "a", "1").unwrap();
}

#[test]
fn a_name_opened_anew_is_another_namespace() {
    let town = Town::new();
    let ann = client(&town, 1);
    let house = |tenant, shard| {
        let home = Home::new(Tenant::new(tenant), shard);
        Lodges::house(&ann, &name("shop"), home).unwrap()
    };
    let first = house(1, EAST);
    assert_eq!(house(1, EAST), first, "found again");
    let second = house(2, EAST);
    assert_ne!(second, first, "erased, and opened again");
    assert_eq!(house(2, EAST), second, "found again");
    assert_eq!(ann.namespace(&name("shop")), Some(second), "by its name");
}

#[test]
fn a_namespace_that_shares_a_shard_takes_calls_about_keys_alone() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = ready(ann.open(&name("shop"))).unwrap();
    let own = ann.locate(shop, b"a").unwrap();
    let refused = ready(ann.call(own, Call::Reshaped));
    assert!(
        matches!(&refused, Some(Reply::Failed(why)) if why.contains("holds keys alone")),
        "{refused:?}"
    );
    let asked = ann.call_on(own, NodeId::new(1), Call::Begin);
    assert_eq!(ready(asked), None, "no one else knows the shard");
}

#[test]
fn a_transaction_on_a_shared_shard_commits_whole_or_not_at_all() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = ready(ann.open(&name("shop"))).unwrap();
    put(&ann, shop, "a", "1").unwrap();
    let bump = |key: &'static str| {
        let ann = &ann;
        async move {
            let mut txn = Coordinator::new(ann).begin(shop);
            let read = txn.get(b"a").await.unwrap().unwrap();
            txn.put(key.as_bytes(), [read.as_slice(), b"+"].concat())
                .await
                .unwrap();
            txn
        }
    };
    let (first, late) = (ready(bump("a")), ready(bump("b")));
    assert!(matches!(ready(first.commit()), Transacted::Committed(_)));
    assert_eq!(get(&ann, shop, b"a"), Some(b"1+".to_vec()), "both parts");
    let late = ready(late.commit());
    assert_eq!(late, Transacted::Aborted, "what it read changed since");
    assert_eq!(get(&ann, shop, b"b"), None, "and nothing of it is left");
    let mut seen = Coordinator::new(&ann).begin(shop);
    assert_eq!(ready(seen.get(b"a")).unwrap(), Some(b"1+".to_vec()));
    let seen = ready(seen.commit());
    assert!(
        matches!(seen, Transacted::Committed(_)),
        "one that only read: {seen:?}"
    );
}

#[test]
fn a_transaction_across_namespaces_that_share_a_shard_is_refused() {
    let town = Town::new();
    let ann = client(&town, 1);
    let [shop, game] = ["shop", "game"].map(|named| ready(ann.open(&name(named))).unwrap());
    let mut txn = Coordinator::new(&ann).begin(shop);
    ready(txn.put(b"a", "apple")).unwrap();
    ready(txn.put_in(game, b"a", "axe")).unwrap();
    let ended = ready(txn.commit());
    assert!(!matches!(ended, Transacted::Committed(_)), "{ended:?}");
    assert_eq!(get(&ann, shop, b"a"), None, "nothing here");
    assert_eq!(get(&ann, game, b"a"), None, "nor there");
}
