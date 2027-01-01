//! Spaces that share a shard, through a client: a directory and a shard,
//! each a ledger that four members keep alike.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_bft::{
    Claim, Credits, Errand, Heir, IngressId, Ledger, Listed as Proofs, Onward, Order, Presence,
    Prices, Residence, Setting, Shared, Tenant, Terms, Till, Time as Moment, reunite,
};
use oleaph_codec::Order as Way;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Algorithm, Chain, Principal, ResistantKey, SigningKey};
use oleaph_meta::SpaceName;
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::founding::{self, Purpose};
use oleaph_meta::tenants::{Ask, Naming, Phase, Taking, Tenants};
use oleaph_shard::{Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{
    Abort, Barred, Deadline, End, KvState, Limit, Span, Version, Window, WriteBatch,
};
use parking_lot::Mutex;

mod apps;
mod mails;
mod recalls;

use super::patience::MOST_STEPS;
use super::{Home, Homes, Lodges, Lodging, Sight, Unopened};
use crate::proved::fixture::{self, ATTESTED, certified, certified_by, encoded, vouchers};
use crate::remote::{Call, Reply, Request};
use crate::shards::reach::Reach;
use crate::signed::{Admitted, Signer, admitted};
use crate::terms::{claim, status, told};
use crate::{Client, Coordinator, Direct, Error, Shards as _, Time, Transacted};

const DIRECTORY: ShardId = ShardId::new(90);
const EAST: ShardId = ShardId::new(91);

/// Another that shares.
const WEST: ShardId = ShardId::new(92);

/// The one that goes on in place of `EAST`, once that is gone.
const NEAR: ShardId = ShardId::new(93);

/// The key of the directory's steward.
const STEWARD: u8 = 98;

/// A directory and the shards it places spaces on, whose members are
/// nodes 1 to 4 each.
#[derive(Debug)]
struct Town {
    ledgers: Mutex<BTreeMap<ShardId, Ledger>>,
    /// How many calls on the eastern shard are lost before one reaches it.
    lost: AtomicU32,
    /// The time of the next heights.
    clock: Mutex<Moment>,
    /// What happens once the western shard awaits a space and took so many
    /// orders more.
    meanwhile: Mutex<Option<(u32, Meanwhile)>>,
}

/// What someone else does to a town while a client is at work.
type Meanwhile = fn(&Arc<Town>);

/// The network: the town, as whoever its members let in reaches it, or as a
/// guest of theirs does that showed the chain it speaks with.
#[derive(Debug, Clone)]
struct Roads(Arc<Town>, Option<Chain>);

impl Roads {
    /// `call` if the members of `shard` answer it.
    fn admitted(&self, shard: ShardId, call: &Call) -> Result<Call, Reply> {
        if self.1.is_none() {
            return Ok(call.clone());
        }
        let shows = |spans: &[Span]| {
            let ledgers = self.0.ledgers.lock();
            ledgers[&shard].shows(self.1.as_ref(), ATTESTED, spans)
        };
        match admitted(call.clone(), shows, |order| Order::decode(order).is_ok())? {
            Admitted::Reads(call) | Admitted::Waits(call) => Ok(call),
        }
    }
}

impl Town {
    fn new() -> Arc<Self> {
        Self::under(Shared::new(DIRECTORY))
    }

    /// One whose spaces pay the steward: a credit for each unit.
    fn charging() -> Arc<Self> {
        let till = Till::new(principal(&key(STEWARD)), Prices::new(1, 0, 1));
        Self::under(Shared::new(DIRECTORY).paid_at(till))
    }

    /// One whose shards but the directory have `rules`.
    fn under(rules: Shared) -> Arc<Self> {
        Self::calling(Naming::AsAsked, rules)
    }

    /// The same, whose directory calls the spaces by `naming`.
    fn calling(naming: Naming, rules: Shared) -> Arc<Self> {
        let tenants = Tenants::new([principal(&key(STEWARD))]).called(naming);
        let directory = ledger(DIRECTORY, [EAST, WEST]).ruled(Arc::new(tenants));
        let sharing = || Arc::new(rules);
        let east = ledger(EAST, [DIRECTORY, WEST]).ruled(sharing());
        let west = ledger(WEST, [DIRECTORY, EAST]).ruled(sharing());
        let ledgers = [(DIRECTORY, directory), (EAST, east), (WEST, west)];
        let town = Self {
            ledgers: Mutex::new(BTreeMap::from(ledgers)),
            lost: AtomicU32::new(0),
            clock: Mutex::new(ATTESTED),
            meanwhile: Mutex::new(None),
        };
        let town = Arc::new(town);
        shares(&town, EAST);
        town
    }

    /// `shard` as it is.
    fn as_it_is(&self, shard: ShardId) -> Ledger {
        self.ledgers.lock().get(&shard).unwrap().clone()
    }

    /// Has the committee of `shard` amend its terms by `setting`.
    fn amend(&self, shard: ShardId, setting: Setting) {
        let mut ledgers = self.ledgers.lock();
        let amended = ledgers.remove(&shard).map(|ledger| {
            let terms = ledger.terms().clone().with(setting);
            (shard, ledger.on(terms))
        });
        ledgers.extend(amended);
    }

    /// Has the committee of `shard` decide `order`: what became of each of
    /// its ingresses.
    fn settle(&self, shard: ShardId, order: &[u8]) -> Vec<crate::Status> {
        let now = *self.clock.lock();
        let settled = self
            .ledgers
            .lock()
            .get_mut(&shard)
            .unwrap()
            .advance(now, [order], &vouchers())
            .unwrap();
        settled.into_iter().map(told).collect()
    }

    /// Has what happens meanwhile happen, if `shard` took the last order that
    /// it waited for.
    fn passed(self: &Arc<Self>, shard: ShardId) {
        let awaits = matches!(
            Residence::of(self.as_it_is(WEST).kv(), SHOP),
            Ok(Some(Residence::Awaited(_)))
        );
        if shard != WEST || !awaits {
            return;
        }
        let meanwhile = self.meanwhile.lock().take();
        match meanwhile {
            Some((0, happens)) => happens(self),
            Some((left, happens)) => {
                *self.meanwhile.lock() = left.checked_sub(1).zip(Some(happens));
            }
            None => {}
        }
    }

    /// What became in `ledger` of an ingress, by its id and its expiry.
    fn became(ledger: &Ledger, (ingress, expiry): &([u8; 32], u64)) -> crate::Status {
        status(ledger.status(IngressId::new(*ingress), Moment::new(*expiry)))
    }

    /// The proof that `ledger` shows of what answers `call`.
    fn proves(ledger: &Ledger, call: &Call) -> Reply {
        claim(call).map_or(Reply::Uncertified, |claim| {
            Reply::Certified(encoded(&certified(ledger, &claim, ATTESTED)))
        })
    }

    /// What `ledger` answers `call`.
    fn answer(ledger: &Ledger, call: &Call) -> Reply {
        match call {
            Call::Certified(call) => Self::proves(ledger, call),
            mails @ Call::Mails(_) => Self::proves(ledger, mails),
            Call::Listed(windows, _) => {
                // Another shard acts on them: it takes a quorum's word.
                let proof = |window: &Window| {
                    certified_by(3, ledger, &Claim::Keys(window.clone()), ATTESTED)
                };
                let mut bytes = Vec::new();
                let proofs = Proofs::new(windows.iter().map(proof).collect()).unwrap();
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
            apps @ (Call::Query(_)
            | Call::Live(_)
            | Call::Within(..)
            | Call::Parting(_)
            | Call::Readiness(_)) => apps::told(ledger, apps.clone()),
            Call::Begin => Reply::Begun {
                shard: ledger.shard().clone(),
                at: ledger.kv().version(),
            },
            Call::Get { at, key } => {
                let view = ledger.kv().view(*at).unwrap();
                let held = view.get(key).unwrap();
                Reply::Value(held.as_deref().map(<[u8]>::to_vec))
            }
            other @ (Call::Latest(..)
            | Call::Stored(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::History(_)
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
            | Call::Words(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Publish(_)
            | Call::Hearing(_)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Share(_)
            | Call::Hold(_)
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
        if !self.0.ledgers.lock().contains_key(shard) {
            return Err(io::ErrorKind::NotFound.into());
        }
        if matches!(call, Call::Successions(_)) {
            return sits(node);
        }
        let call = &match self.admitted(*shard, call) {
            Ok(call) => call,
            Err(told) => return Ok(told),
        };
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
            self.0.passed(*shard);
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

thread_local! {
    /// What happens as somebody on this thread pauses next.
    static PAUSE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// A clock that stands where the members attested what they hold.
#[derive(Debug)]
struct Noon;

impl Time for Noon {
    fn now(&self) -> Deadline {
        ATTESTED.moment()
    }

    async fn pause(&self, _length: Duration) {
        if let Some(happens) = PAUSE.take() {
            happens();
        }
    }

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

/// The ledger of `shard`, which believes the committees of `peers`.
fn ledger(shard: ShardId, peers: [ShardId; 2]) -> Ledger {
    let first = Terms::first().with(Setting::Prove);
    let terms = peers.into_iter().fold(first, |terms, peer| {
        terms.with(Setting::Peer(peer, SpaceId::DEFAULT, vouchers()))
    });
    let whole = Shard::whole(SpaceId::DEFAULT, shard);
    Ledger::new(ShardState::new(whole, KvState::default())).on(terms)
}

/// Where any of the shards stands.
fn standing() -> Standing {
    let peers = (1..=4_u8).map(|id| {
        let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000);
        let peer = Peer::new(addr, ResistantKey::new(key(id).verifying_key()).unwrap());
        (NodeId::new(u64::from(id)), peer)
    });
    Standing::new(vouchers(), peers.collect())
}

/// A client of `town` that signs as `seed`'s key, given each charter.
fn client(town: &Arc<Town>, seed: u8) -> Client<Roads, Noon> {
    comes(Roads(Arc::clone(town), None), seed)
}

/// The same, as a guest of the members, who do not know it.
fn guest(town: &Arc<Town>, seed: u8) -> Client<Roads, Noon> {
    let chain = Chain::direct(key(seed).verifying_key());
    comes(Roads(Arc::clone(town), Some(chain)), seed)
}

fn comes(roads: Roads, seed: u8) -> Client<Roads, Noon> {
    Client::new(roads, Noon, BTreeMap::new(), u64::from(seed))
        .listing((DIRECTORY, Naming::AsAsked), standing())
        .sharing(EAST, standing())
        .sharing(WEST, standing())
        .signing(Signer::key(key(seed)))
}

/// What the space is here that `client` opens by `called`.
fn opens(client: &Client<Roads, Noon>, called: &str) -> Result<SpaceId, Unopened> {
    let opened = ready(client.lodging().open(&name(called)));
    opened.map(|(space, _)| space)
}

/// What `future` comes to, which waits at most for the writes made at the
/// same moment.
fn ready<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let polled = std::iter::repeat_with(|| future.as_mut().now_or_never());
    polled.take(100).flatten().next().expect("nothing waits")
}

fn name(name: &str) -> SpaceName {
    name.parse().unwrap()
}

fn get(client: &Client<Roads, Noon>, space: SpaceId, key: &[u8]) -> Option<Vec<u8>> {
    ready(Direct::new(client).get(space, key)).unwrap()
}

fn put(client: &Client<Roads, Noon>, space: SpaceId, key: &str, value: &str) -> Result<(), Error> {
    let batch = WriteBatch::new().put(key, value);
    ready(Direct::new(client).write(space, batch)).map(drop)
}

#[test]
fn a_space_is_written_and_read_as_soon_as_it_is_open() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    let game = opens(&bob, "game").unwrap();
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
fn a_window_ends_where_the_space_s_own_keys_fill_it() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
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
        let own = Shard::whole(SpaceId::DEFAULT, EAST);
        let _read = ready(Home::new(tenant, EAST).call((own, Sight::Open), scan, shard)).unwrap();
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
fn a_client_finds_a_space_by_its_name_alone() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();

    let later = client(&town, 1);
    let found = ready(later.resolve(&name("shop"))).unwrap();
    assert_eq!(get(&later, found, b"a"), Some(b"apple".to_vec()), "there");
    assert_eq!(ready(later.learn_named(&name("shop"))), Some(found), "same");
    assert_eq!(later.usable(&name("shop")), Some(found), "vouched for");
    let other = opens(&later, "stall").unwrap();
    assert_ne!(other, found, "each under an id of its own");
    assert_eq!(get(&later, other, b"a"), None, "and keys of its own");
    assert_eq!(
        ready(later.learn_named(&name("nowhere"))),
        None,
        "no one's name"
    );
    assert!(
        opens(&ann, "shop").is_ok_and(|again| again == shop),
        "opened before"
    );
}

#[test]
fn a_client_without_the_directory_s_charter_reads_nothing() {
    let town = Town::new();
    let _shop = opens(&client(&town, 1), "shop").unwrap();
    let astray = Client::new(Roads(town, None), Noon, BTreeMap::new(), 9);
    let astray = astray.signing(Signer::key(key(1)));
    let told = ready(astray.lodging().tenancy(&name("shop"))).err();
    assert_eq!(told, Some(Unopened::Unanchored));
    let paid = ready(astray.lodging().pay(&name("shop"), Credits::new(1)));
    assert_eq!(paid, Err(Unopened::Unanchored));
}

/// A client of `town` that signs as `seed`'s key, given the charter of the
/// directory alone.
fn newcomer(town: &Arc<Town>, seed: u8) -> Client<Roads, Noon> {
    let roads = Roads(Arc::clone(town), None);
    Client::new(roads, Noon, BTreeMap::new(), u64::from(seed))
        .listing((DIRECTORY, Naming::AsAsked), standing())
        .signing(Signer::key(key(seed)))
}

#[test]
fn the_directory_s_charter_leads_a_client_to_every_shard() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = newcomer(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    assert_eq!(ann.standings().get(&EAST), Some(&standing()));
    let steward = newcomer(&town, STEWARD);
    assert_eq!(
        ready(steward.lodging().rehouse(&name("shop"), WEST)),
        Ok(())
    );
    assert_eq!(get(&ann, shop, b"a"), Some(b"apple".to_vec()), "followed");
    put(&ann, shop, "a", "pear").unwrap();
}

#[test]
fn a_client_goes_by_what_it_followed_a_shard_to_itself() {
    let town = Town::new();
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7001);
    let told = standing();
    let elsewhere = told.peers().iter().map(|(id, peer)| {
        let moved = Peer::new(addr, peer.key().clone());
        (*id, moved)
    });
    let other = Standing::new(vouchers(), elsewhere.collect());
    asked(&town, &Ask::Stand(EAST, Box::new(other)));
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    assert_eq!(ann.standings().get(&EAST), Some(&told));
}

#[test]
fn a_space_is_its_owner_s_alone() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    assert_eq!(opens(&bob, "shop"), Err(Unopened::Taken), "the name");
    let seen = ready(bob.resolve(&name("shop"))).unwrap();
    assert!(put(&bob, seen, "a", "ash").is_err(), "nor written to");
    assert_eq!(
        ready(bob.lodging().erase(&name("shop"))),
        Err(Unopened::Taken)
    );
    assert_eq!(get(&ann, shop, b"a"), None, "as it was");
}

//= docs/shared-shards.md#tag-the-names
//# `open shop` again: you get the space you have, not another
#[test]
fn a_directory_that_tags_names_has_one_for_each_who_asks() {
    let town = Town::calling(Naming::Tagged, Shared::new(DIRECTORY));
    let tagging = (DIRECTORY, Naming::Tagged);
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed).listing(tagging, standing()));
    let (shop, hers) = ready(ann.lodging().open(&name("shop"))).unwrap();
    assert_eq!(hers, name("shop-r6f6zyk"));
    let again = ready(ann.lodging().open(&name("shop")));
    assert_eq!(again, Ok((shop, hers.clone())), "opened before");
    let his = ready(bob.lodging().open_for(&name("shop"), principal(&key(2))));
    assert_eq!(his, Ok(name("shop-gbtczx4")), "his own");

    put(&ann, shop, "a", "apple").unwrap();
    let found = ready(bob.resolve(&hers)).unwrap();
    assert_eq!(get(&bob, found, b"a"), Some(b"apple".to_vec()), "found");
    // The tag of hers after another name, no tag, and one of none.
    for called in ["till-r6f6zyk", "shop", "shop-6h7jzvn"] {
        let unknown = ready(bob.lodging().tenancy(&name(called))).err();
        assert_eq!(unknown, Some(Unopened::Unnamed), "{called}");
    }
    let long = ready(ann.lodging().open(&name(&"a".repeat(56))));
    assert_eq!(long, Err(Unopened::Lengthy));

    assert_eq!(
        ready(ann.lodging().erase(&name("shop"))),
        Err(Unopened::Unnamed)
    );
    assert_eq!(ready(ann.lodging().erase(&hers)), Ok(()));
    let erasing = ready(ann.lodging().open(&name("shop")));
    assert_eq!(erasing, Err(Unopened::Taken), "until it is gone");
}

#[test]
fn a_space_opened_for_another_is_that_one_s_alone() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let [hers, his] = [1, 2].map(|seed| principal(&key(seed)));
    for again in ["at first", "again"] {
        let opened = ready(bob.lodging().open_for(&name("shop"), hers));
        assert_eq!(opened, Ok(name("shop")), "{again}");
    }
    let stolen = ready(bob.lodging().open_for(&name("shop"), his));
    assert_eq!(stolen, Err(Unopened::Taken), "not his now");
    assert_eq!(opens(&bob, "shop"), Err(Unopened::Taken));

    // Its shard holds it already.
    let held = Residence::tenancy(town.ledgers.lock()[&EAST].kv(), SHOP);
    assert!(held.unwrap().is_some(), "it is there");
    let shop = ready(ann.resolve(&name("shop"))).unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    assert_eq!(get(&ann, shop, b"a"), Some(b"apple".to_vec()));
    let seen = ready(bob.resolve(&name("shop"))).unwrap();
    assert!(put(&bob, seen, "a", "ash").is_err(), "nor written to");
}

#[test]
fn a_guest_does_with_its_own_what_anyone_does_and_sees_no_other_s() {
    let town = Town::charging();
    shares(&town, WEST);
    let [ann, bob, till] = [1, 2, STEWARD].map(|seed| guest(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    for again in ["shop"; 2] {
        assert_eq!(
            ready(till.lodging().pay(&name(again), Credits::new(9))),
            Ok(())
        );
        assert_eq!(
            ready(ann.lodging().pay(&name(again), Credits::new(99))),
            Err(Unopened::Unentrusted)
        );
        assert_eq!(
            ready(bob.lodging().pay(&name(again), Credits::new(99))),
            Err(Unopened::Unentrusted)
        );
    }
    put(&ann, shop, "a", "ale").unwrap();
    let keys = [b"a".to_vec(), b"b".to_vec(), b"a".to_vec()];
    let read = |by: &Client<_, _>, id| ready(Direct::new(by).get_all(id, &keys));
    let ale = Some(b"ale".to_vec());
    assert_eq!(read(&ann, shop).unwrap(), [ale.clone(), None, ale.clone()]);
    let (_, tenancy) = ready(ann.lodging().tenancy(&name("shop"))).unwrap();
    assert_eq!(tenancy.account().paid(), Credits::new(9));

    let seen = ready(bob.resolve(&name("shop"))).unwrap();
    let why = Abort::Barred(Barred::Unallowed);
    let read = read(&bob, seen);
    assert!(
        matches!(&read, Err(Error::Refused(abort)) if *abort == why),
        "{read:?}"
    );
    assert!(put(&bob, seen, "a", "ash").is_err(), "nor written to");
    assert_eq!(
        ready(bob.lodging().tenancy(&name("shop"))).err(),
        Some(Unopened::Taken)
    );

    // It follows its own where that goes, also once nothing of it is left.
    assert_eq!(
        ready(steward(&town).lodging().rehouse(&name("shop"), WEST)),
        Ok(())
    );
    run_errands(&town);
    let left = Residence::of(town.ledgers.lock()[&EAST].kv(), SHOP).unwrap();
    assert_eq!(left, None, "the shard forgot it");
    assert_eq!(get(&ann, shop, b"a"), ale);
    put(&ann, shop, "a", "axe").unwrap();
    let (shard, _) = ready(ann.lodging().tenancy(&name("shop"))).unwrap();
    assert_eq!(shard, WEST);
}

#[test]
fn a_guest_whose_space_is_not_there_yet_is_told_to_wait() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = guest(&town, 1);
    let bytes = Ask::Open(name("shop")).to_bytes().unwrap();
    let listed = ready(ann.submit(DIRECTORY, bytes, None)).unwrap();
    assert!(super::committed(&listed).is_some(), "{listed:?}");
    assert_eq!(
        ready(ann.lodging().tenancy(&name("shop"))).err(),
        Some(Unopened::Pending)
    );
    let strange = ready(guest(&town, 2).lodging().tenancy(&name("shop"))).err();
    assert_eq!(strange, Some(Unopened::Taken), "not its own to wait for");
    let shop = ready(ann.resolve(&name("shop"))).unwrap();
    let read = ready(Direct::new(&ann).get(shop, b"a"));
    assert!(!matches!(&read, Err(Error::Refused(_)) | Ok(_)), "{read:?}");
}

#[test]
fn a_guest_waits_for_a_space_on_its_way_that_it_is_not_shown_yet() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = guest(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    run_errands(&town);
    let lodging = Lodging::new(&ann);
    let landed = |taker| ready(lodging.landed(SHOP, [EAST, taker]));
    assert_eq!(landed(WEST), Err(Unopened::Pending), "none of it came");
    let nowhere = landed(ShardId::new(99));
    assert_eq!(nowhere, Err(Unopened::Unanchored), "no use waiting");
}

#[test]
fn an_erased_space_goes_by_its_name_no_more() {
    let town = Town::new();
    let ann = client(&town, 1);
    assert_eq!(
        ready(ann.lodging().erase(&name("shop"))),
        Err(Unopened::Unnamed)
    );
    let _shop = opens(&ann, "shop").unwrap();
    assert_eq!(ready(ann.lodging().erase(&name("shop"))), Ok(()));
    assert_eq!(
        ready(ann.lodging().erase(&name("shop"))),
        Ok(()),
        "asked before"
    );
    let later = client(&town, 1);
    let found = ready(Lodging::new(&later).lodged(&name("shop")));
    assert_eq!(found, Ok(None), "gone");
    // What opens the next brings the shard the errand before its own.
    let next = opens(&later, "stall").unwrap();
    put(&later, next, "a", "ale").unwrap();
    assert_eq!(get(&later, next, b"a"), Some(b"ale".to_vec()));
}

#[test]
fn a_space_its_shard_did_not_open_yet_is_told_pending() {
    let town = Town::new();
    let ann = client(&town, 1);
    town.lost.store(u32::MAX, Ordering::Relaxed);
    let opened = opens(&ann, "shop");
    assert_eq!(opened, Err(Unopened::Pending), "listed, and no more");
    let left = town.lost.swap(0, Ordering::Relaxed);
    let asked = usize::try_from(u32::MAX - left).unwrap();
    // Far fewer than in as many rounds as it brings errands.
    assert!(
        (1..8 * MOST_STEPS).contains(&asked),
        "gave up after {asked}"
    );
    assert!(opens(&ann, "shop").is_ok(), "asked again");
}

/// Has `shard` take `command` on what proves that `from` holds `window`,
/// as whoever carries it does: whether it changed anything.
fn carried(
    carrier: &Client<Roads, Noon>,
    (from, window): (ShardId, Window),
    (shard, command): (ShardId, Vec<u8>),
) -> bool {
    let vouchers = vouchers();
    let members = vouchers.committee().members();
    let listed =
        ready(carrier.listed(from, members, (vec![window], Deadline::ZERO), |_| true)).unwrap();
    let grounds = listed.into_grounds().unwrap();
    let reply = ready(carrier.submit(shard, command, Some(&grounds))).unwrap();
    super::committed(&reply).is_some()
}

/// Asks `ask` of the directory of `town`, as its steward.
fn asked(town: &Arc<Town>, ask: &Ask) {
    let bytes = ask.to_bytes().unwrap();
    let reply = ready(client(town, STEWARD).submit(DIRECTORY, bytes, None)).unwrap();
    assert!(super::committed(&reply).is_some(), "{ask:?}: {reply:?}");
}

/// Has the directory place spaces on `shard`, and tell where it stands.
fn shares(town: &Arc<Town>, shard: ShardId) {
    asked(town, &Ask::Stand(shard, Box::new(standing())));
    asked(town, &Ask::Share(shard));
}

/// Has each of the shards that share run the errands the directory asks.
fn run_errands(town: &Arc<Town>) {
    let carrier = client(town, STEWARD).sharing(NEAR, standing());
    let lodging = Lodging::new(&carrier);
    for shard in [EAST, NEAR, WEST] {
        if !town.ledgers.lock().contains_key(&shard) {
            continue;
        }
        while let Some(place) = ready(lodging.ran(shard, None)).unwrap()
            && ready(lodging.bring(DIRECTORY, (shard, place))).is_some()
        {}
    }
}

/// Brings `to` what `from` holds of `tenant`, until that has it let go or, once
/// it did, until it is there.
fn land(town: &Arc<Town>, tenant: Tenant, [from, to]: [ShardId; 2]) {
    let carrier = client(town, STEWARD);
    let residence = |shard: ShardId| {
        let ledgers = town.ledgers.lock();
        Residence::of(ledgers[&shard].kv(), tenant).unwrap()
    };
    while let Some(Residence::Awaited(awaited)) = residence(to) {
        let is_leaving = matches!(residence(from), Some(Residence::Leaving(..)));
        if is_leaving && awaited.is_copied(tenant) {
            return;
        }
        let chunk = awaited.chunk(tenant).unwrap();
        assert!(
            carried(&carrier, (from, chunk), (to, tenant.landing())),
            "it lands"
        );
    }
}

/// Has `from` let `tenant` go, of which `to` has nearly all.
fn let_go(town: &Arc<Town>, tenant: Tenant, [from, to]: [ShardId; 2]) {
    let carrier = client(town, STEWARD);
    let record = Window::from(Span::only(&tenant.record()));
    let went = carried(&carrier, (to, record), (from, tenant.landing()));
    assert!(went, "it goes");
}

/// Has the directory learn what it waits for of `tenant`.
fn learn(town: &Arc<Town>, tenant: Tenant) {
    let ledgers = town.ledgers.lock();
    let listed = Tenants::listed(ledgers.get(&DIRECTORY).unwrap().kv(), tenant);
    drop(ledgers);
    let (shard, awaited) = listed.unwrap().unwrap().awaits(tenant).unwrap();
    let after = End::Before([&awaited[..], &[0]].concat());
    let key = Span::new(awaited, after).unwrap().into();
    let command = Ask::Learn(tenant).to_bytes().unwrap();
    let carrier = client(town, STEWARD);
    assert!(carried(&carrier, (shard, key), (DIRECTORY, command)));
}

const SHOP: Tenant = Tenant::new(1);

/// Where in a shard a space is tells what its apps say from what another's do.
#[test]
fn a_client_tells_the_spaces_it_knows_of_the_shards_they_share() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    let occupants = |shard| {
        let committees = ann.committees();
        let (occupants, committee) = committees.get(&shard)?;
        assert!(!committee.is_empty());
        assert_eq!(occupants.of(None), None, "whose shard it is");
        occupants.of(Some(&SHOP.prefix()))
    };
    assert_eq!([EAST, WEST].map(occupants), [Some(shop), None]);
    let steward = steward(&town);
    ready(steward.lodging().rehouse(&name("shop"), WEST)).unwrap();
    ready(ann.learn_committees());
    assert_eq!([EAST, WEST].map(occupants), [None, Some(shop)]);
}

#[test]
fn a_client_learns_where_a_space_was_and_goes_to_where_it_is() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    let left = || {
        let left = ready(ann.lodging().left(&name("shop"), 0)).unwrap();
        left.into_keys().collect::<Vec<_>>()
    };
    assert_eq!(left(), [], "it never moved");
    ready(steward(&town).lodging().rehouse(&name("shop"), WEST)).unwrap();
    assert_eq!(ann.home(shop), Some((EAST, SHOP)), "none told it");
    assert_eq!(left(), [EAST]);
    assert_eq!(ann.home(shop), Some((WEST, SHOP)));
}

#[test]
fn a_client_follows_a_space_that_moves() {
    let town = Town::new();
    shares(&town, WEST);
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    assert_eq!(ready(bob.resolve(&name("shop"))), Ok(shop));

    asked(&town, &Ask::Move(SHOP, WEST));
    run_errands(&town);
    let apple = Some(b"apple".to_vec());
    land(&town, SHOP, [EAST, WEST]);
    put(&ann, shop, "a", "plum").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    assert!(ready(ann.lodging().tenancy(&name("shop"))).is_ok_and(|(shard, _)| shard == EAST));
    let_go(&town, SHOP, [EAST, WEST]);
    assert_eq!(get(&ann, shop, b"a"), apple, "the giver answers");
    assert!(put(&ann, shop, "a", "pear").is_err(), "neither is written");
    assert_eq!(opens(&ann, "shop"), Ok(shop), "still open");
    let later = client(&town, 1);
    let found = ready(later.resolve(&name("shop"))).unwrap();
    assert_eq!(get(&later, found, b"a"), apple, "found as it moves");

    land(&town, SHOP, [EAST, WEST]);
    assert_eq!(get(&ann, shop, b"a"), apple, "until the directory knows");
    learn(&town, SHOP);
    put(&ann, shop, "a", "pear").unwrap();
    let pear = Some(b"pear".to_vec());
    assert_eq!(get(&ann, shop, b"a"), pear, "where it is now");
    assert_eq!(get(&bob, shop, b"a"), pear, "who wrote nothing learns too");
    let all = ready(Direct::new(&later).range(found, &Span::FULL)).unwrap();
    assert_eq!(all, [(b"a".to_vec(), b"pear".to_vec())], "nor of a span");

    // And once the giver holds nothing of it.
    let late = client(&town, 2);
    let _found = ready(late.resolve(&name("shop"))).unwrap();
    run_errands(&town);
    learn(&town, SHOP);
    assert_eq!(get(&late, shop, b"a"), pear);
    let stolen = put(&bob, shop, "a", "stolen");
    assert!(matches!(stolen, Err(Error::Refused(_))), "{stolen:?}");
}

/// A client of `town` that signs as its directory's steward.
fn steward(town: &Arc<Town>) -> Client<Roads, Noon> {
    client(town, STEWARD)
}

#[test]
fn a_steward_moves_a_space_at_once() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let [shop, stall] = ["shop", "stall"].map(|called| opens(&ann, called).unwrap());
    put(&ann, shop, "a", "apple").unwrap();
    put(&ann, stall, "a", "axe").unwrap();

    let steward = steward(&town);
    assert_eq!(
        ready(steward.lodging().rehouse(&name("shop"), WEST)),
        Ok(())
    );
    put(&ann, shop, "b", "pear").unwrap();
    let west = town.ledgers.lock();
    let held = Residence::tenancy(west[&WEST].kv(), SHOP).unwrap();
    assert!(held.is_some(), "it is there");
    drop(west);
    assert_eq!(get(&ann, shop, b"a"), Some(b"apple".to_vec()), "all of it");
    assert_eq!(get(&ann, stall, b"a"), Some(b"axe".to_vec()), "another's");
    assert_eq!(
        ready(steward.lodging().rehouse(&name("shop"), WEST)),
        Ok(()),
        "there already"
    );
}

#[test]
fn whom_the_spaces_pay_says_how_much_was_paid() {
    let town = Town::charging();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    let unpaid = put(&ann, shop, "a", "apple");
    let why = Abort::Barred(Barred::Unpaid);
    assert!(
        matches!(&unpaid, Err(Error::Refused(abort)) if *abort == why),
        "{unpaid:?}"
    );

    let steward = steward(&town);
    let pay = |by: &Client<_, _>, called, paid| {
        ready(by.lodging().pay(&name(called), Credits::new(paid)))
    };
    assert_eq!(pay(&ann, "shop", 9), Err(Unopened::Unentrusted));
    assert_eq!(pay(&steward, "game", 9), Err(Unopened::Unnamed));
    for paid in [1, 1, 0] {
        assert_eq!(pay(&steward, "shop", paid), Ok(()), "{paid}");
    }
    put(&ann, shop, "a", "apple").unwrap();
    assert!(put(&ann, shop, "a", "pear").is_err(), "one was paid for");

    // It is paid for where it goes, with all that was paid before.
    assert_eq!(
        ready(steward.lodging().rehouse(&name("shop"), WEST)),
        Ok(())
    );
    assert_eq!(pay(&steward, "shop", 2), Ok(()));
    let (shard, tenancy) = ready(ann.lodging().tenancy(&name("shop"))).unwrap();
    let account = tenancy.account();
    assert_eq!(
        (shard, account.paid(), account.left()),
        (WEST, Credits::new(2), Credits::new(1))
    );
    put(&ann, shop, "a", "pear").unwrap();
    assert_eq!(
        ready(ann.lodging().tenancy(&name("game"))).err(),
        Some(Unopened::Unnamed)
    );
}

#[test]
fn a_deposit_that_is_not_answered_is_not_said_to_be_refused() {
    let town = Town::charging();
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    let steward = steward(&town);
    let mut paid = 0;
    // Losing the first calls loses the deposit, or also what is read after it.
    for lost in 0..32 {
        paid += 1;
        town.lost.store(lost, Ordering::Relaxed);
        let told = ready(steward.lodging().pay(&name("shop"), Credits::new(paid)));
        town.lost.store(0, Ordering::Relaxed);
        assert_ne!(told, Err(Unopened::Unentrusted), "{lost} calls lost");
    }
}

#[test]
fn what_is_paid_for_a_space_that_moves_waits_until_it_came() {
    let town = Town::charging();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    run_errands(&town);
    let steward = steward(&town);
    let pay = |paid| ready(steward.lodging().pay(&name("shop"), Credits::new(paid)));
    assert_eq!(pay(4), Ok(()), "it did not go yet");
    land(&town, SHOP, [EAST, WEST]);
    let_go(&town, SHOP, [EAST, WEST]);
    assert_eq!(pay(5), Err(Unopened::Pending));
    let (shard, _) = ready(ann.lodging().tenancy(&name("shop"))).unwrap();
    assert_eq!(shard, EAST, "which gave it, and tells of it still");
}

#[test]
fn a_space_that_goes_elsewhere_is_not_said_to_be_moved_here() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    let moved = ready(steward(&town).lodging().rehouse(&name("shop"), EAST));
    assert_eq!(moved, Err(Unopened::Refused));
}

#[test]
fn a_space_found_where_it_was_is_routed_as_before() {
    let mut homes = Homes::default();
    let home = Home::new(SHOP, EAST);
    let first = homes.house(&BTreeMap::new(), None, home).unwrap();
    let known = first.space();
    let maps = BTreeMap::from([(known, first.clone())]);
    let again = homes.house(&maps, Some(known), home).unwrap();
    assert!(again.iter().eq(first.iter()), "{again:?}");
}

#[test]
fn whoever_moves_a_space_waits_until_the_directory_knows_from_anyone() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    let ledgers = town.ledgers.lock();
    let moving = Tenants::listed(ledgers[&DIRECTORY].kv(), SHOP).unwrap();
    drop(ledgers);
    let moving = moving.unwrap();
    let steward = steward(&town);
    let lodging = Lodging::new(&steward);
    let learnt = || ready(lodging.learnt(DIRECTORY, (SHOP, &moving)));
    assert_eq!(learnt(), Err(Unopened::Pending), "it is not there");
    run_errands(&town);
    land(&town, SHOP, [EAST, WEST]);
    let_go(&town, SHOP, [EAST, WEST]);
    land(&town, SHOP, [EAST, WEST]);
    learn(&town, SHOP);
    assert_eq!(learnt(), Ok(()), "another told it");
}

#[test]
fn anyone_brings_what_another_moves() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    let bob = client(&town, 2);
    let convey = || ready(bob.lodging().convey(DIRECTORY, SHOP));
    assert_eq!(convey(), Ok(()), "it moves nowhere");
    put(&ann, shop, "a", "pear").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    assert_eq!(convey(), Ok(()));
    let ledgers = town.ledgers.lock();
    let listed = Tenants::listed(ledgers[&DIRECTORY].kv(), SHOP).unwrap();
    drop(ledgers);
    let listed = listed.unwrap();
    assert_eq!((listed.shard(), listed.phase()), (WEST, Phase::Open));
    put(&ann, shop, "b", "plum").unwrap();
    assert_eq!(get(&ann, shop, b"a"), Some(b"pear".to_vec()), "all of it");
}

#[test]
fn a_move_goes_on_where_it_stopped() {
    for errands in [false, true] {
        let town = Town::new();
        shares(&town, WEST);
        let ann = client(&town, 1);
        let shop = opens(&ann, "shop").unwrap();
        put(&ann, shop, "a", "apple").unwrap();
        asked(&town, &Ask::Move(SHOP, WEST));
        if errands {
            run_errands(&town);
        }
        let steward = steward(&town);
        assert_eq!(
            ready(steward.lodging().rehouse(&name("shop"), WEST)),
            Ok(())
        );
        put(&ann, shop, "a", "pear").unwrap();
    }
}

#[test]
fn only_a_steward_moves_a_space_and_only_where_some_share() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    let moved = |by: &Client<_, _>, called, to| ready(by.lodging().rehouse(&name(called), to));
    assert_eq!(moved(&ann, "shop", WEST), Err(Unopened::Refused), "hers");
    let steward = steward(&town);
    assert_eq!(moved(&steward, "shop", WEST), Err(Unopened::Refused));
    assert_eq!(moved(&steward, "game", EAST), Err(Unopened::Unnamed));
    put(&ann, shop, "a", "apple").unwrap();
}

#[test]
fn a_steward_reserves_a_shard_for_a_space_at_once() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    let reserved = |by: &Client<_, _>, called, to| ready(by.lodging().reserve(&name(called), to));
    assert_eq!(reserved(&ann, "shop", WEST), Err(Unopened::Refused), "hers");
    let steward = steward(&town);
    assert_eq!(reserved(&steward, "game", WEST), Err(Unopened::Unnamed));
    let untold = reserved(&steward, "shop", WEST);
    assert_eq!(
        untold,
        Err(Unopened::Refused),
        "nobody said where it stands"
    );
    asked(&town, &Ask::Stand(WEST, Box::new(standing())));
    // The second time it is there, and stays.
    for _ in 0..2 {
        assert_eq!(reserved(&steward, "shop", WEST), Ok(()));
    }
    put(&ann, shop, "b", "pear").unwrap();
    assert_eq!(get(&ann, shop, b"a"), Some(b"apple".to_vec()), "all of it");
    let homes = ["shop", "game", "blog"].map(|called| {
        let _open = opens(&ann, called).unwrap();
        ready(ann.lodging().tenancy(&name(called))).unwrap().0
    });
    assert_eq!(homes, [WEST, EAST, EAST], "no other is there");
    assert_eq!(reserved(&steward, "game", WEST), Err(Unopened::Refused));
}

#[test]
fn a_steward_has_a_shard_founded_for_a_space() {
    let town = Town::new();
    let ann = client(&town, 1);
    let _shop = opens(&ann, "shop").unwrap();
    let new = ShardId::new(93);
    let found =
        |by: &Client<_, _>, called| ready(by.lodging().found_for(&name(called), (new, EAST)));
    assert_eq!(found(&ann, "shop"), Err(Unopened::Refused), "hers");
    let steward = steward(&town);
    assert_eq!(found(&steward, "game"), Err(Unopened::Unnamed));
    assert_eq!(found(&steward, "shop"), Ok(()));
    let wanted = founding::of(town.ledgers.lock()[&DIRECTORY].kv(), EAST).unwrap();
    let wanted = wanted.map(|wanted| (wanted.shard(), wanted.purpose()));
    assert_eq!(wanted, Some((new, Purpose::Only(SHOP))));
}

#[test]
fn a_shard_is_reserved_for_a_space_that_is_on_its_way_there() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    asked(&town, &Ask::Move(SHOP, WEST));
    let steward = steward(&town);
    assert_eq!(
        ready(steward.lodging().reserve(&name("shop"), WEST)),
        Ok(())
    );
    put(&ann, shop, "a", "apple").unwrap();
    let refused = ready(steward.lodging().rehouse(&name("shop"), WEST));
    assert_eq!(refused, Ok(()), "there already");
    let sharers = Tenants::sharers(town.ledgers.lock()[&DIRECTORY].kv()).unwrap();
    assert_eq!(sharers, [(EAST, Taking::Any), (WEST, Taking::Only(SHOP))]);
}

#[test]
fn what_began_before_a_space_moved_does_not_commit_after() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "1").unwrap();
    let mut begun = Coordinator::new(&ann).begin(shop);
    assert_eq!(ready(begun.get(b"a")).unwrap(), Some(b"1".to_vec()));
    ready(begun.put(b"a", "2")).unwrap();

    asked(&town, &Ask::Move(SHOP, WEST));
    run_errands(&town);
    land(&town, SHOP, [EAST, WEST]);
    let_go(&town, SHOP, [EAST, WEST]);
    land(&town, SHOP, [EAST, WEST]);
    learn(&town, SHOP);
    put(&ann, shop, "a", "3").unwrap();
    let ended = ready(begun.commit());
    assert!(!matches!(ended, Transacted::Committed(_)), "{ended:?}");
    assert_eq!(get(&ann, shop, b"a"), Some(b"3".to_vec()), "not undone");
}

#[test]
fn a_client_does_not_take_an_erased_space_for_an_empty_one() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    ready(client(&town, 1).lodging().erase(&name("shop"))).unwrap();
    run_errands(&town);
    let read = ready(Direct::new(&ann).get(shop, b"a"));
    assert!(matches!(read, Err(Error::Failed(_))), "{read:?}");
}

#[test]
fn a_client_waits_for_the_shard_to_open_its_space() {
    let town = Town::new();
    let ann = client(&town, 1);
    town.lost.store(16, Ordering::Relaxed);
    let shop = opens(&ann, "shop").unwrap();
    assert_eq!(
        town.lost.load(Ordering::Relaxed),
        0,
        "asked until it was heard"
    );
    put(&ann, shop, "a", "1").unwrap();
}

#[test]
fn a_name_opened_anew_is_another_space() {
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
    assert_eq!(ann.space(&name("shop")), Some(second), "by its name");
}

#[test]
fn a_space_that_shares_a_shard_takes_calls_about_keys_and_apps_alone() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    let own = ann.locate(shop, b"a").unwrap();
    let refused = ready(ann.call(own, Call::Reshaped));
    assert!(
        matches!(&refused, Some(Reply::Failed(why)) if why.contains("holds keys and apps alone")),
        "{refused:?}"
    );
    let asked = ann.ask_one(NodeId::new(1), Request::Shard(own, Call::Begin));
    assert_eq!(ready(asked), None, "a call alone tells whether it is there");
}

#[test]
fn a_transaction_on_a_shared_shard_commits_whole_or_not_at_all() {
    let town = Town::new();
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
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
fn a_transaction_across_spaces_that_share_a_shard_is_refused() {
    let town = Town::new();
    let ann = client(&town, 1);
    let [shop, game] = ["shop", "game"].map(|named| opens(&ann, named).unwrap());
    let mut txn = Coordinator::new(&ann).begin(shop);
    ready(txn.put(b"a", "apple")).unwrap();
    ready(txn.put_in(game, b"a", "axe")).unwrap();
    let ended = ready(txn.commit());
    assert!(!matches!(ended, Transacted::Committed(_)), "{ended:?}");
    assert_eq!(get(&ann, shop, b"a"), None, "nothing here");
    assert_eq!(get(&ann, game, b"a"), None, "nor there");
}

/// Has `NEAR` go on from `past` in place of `EAST`, which is gone, and the
/// directory know.
fn goes_on(town: &Arc<Town>, past: Ledger) {
    let believes = |shard| Setting::Peer(shard, SpaceId::DEFAULT, vouchers());
    let terms = [DIRECTORY, WEST].map(believes).into_iter();
    let terms = terms.fold(Terms::first().with(Setting::Prove), Terms::with);
    let whole = Shard::whole(SpaceId::DEFAULT, NEAR);
    let parted = reunite([past]).unwrap().renamed(whole, terms).unwrap();
    let near = Ledger::born(parted).unwrap();
    let near = near.ruled(Arc::new(Shared::new(DIRECTORY)));
    let mut ledgers = town.ledgers.lock();
    let _gone = ledgers.remove(&EAST);
    let _new = ledgers.insert(NEAR, near);
    drop(ledgers);
    town.amend(WEST, believes(NEAR));
    town.amend(DIRECTORY, believes(NEAR));
    asked(town, &Ask::Stand(NEAR, Box::new(standing())));
    let heir = Heir::new(NEAR, vouchers().domain());
    town.amend(DIRECTORY, Setting::Replace(EAST, heir));
    let runs = Window::from(Span::only(Errand::COUNT));
    let replace = Ask::Replace(EAST).to_bytes().unwrap();
    let carrier = client(town, STEWARD);
    assert!(carried(&carrier, (NEAR, runs), (DIRECTORY, replace)));
}

/// What `shard` of `town` has of `tenant`.
fn residence(town: &Town, shard: ShardId, tenant: Tenant) -> Option<Residence> {
    Residence::of(town.as_it_is(shard).kv(), tenant).unwrap()
}

/// How the directory of `town` lists `tenant`: where, and how it is there.
fn lists(town: &Town, tenant: Tenant) -> (ShardId, Phase) {
    let directory = town.as_it_is(DIRECTORY);
    let listed = Tenants::listed(directory.kv(), tenant).unwrap().unwrap();
    (listed.shard(), listed.phase())
}

const APPLE: Option<&[u8]> = Some(b"apple");
const PEAR: Option<&[u8]> = Some(b"pear");

//= docs/backup.md#replace-a-shared-shard
//# Clients need no change, and the owners of the spaces do nothing.
#[test]
fn a_client_goes_on_where_its_shard_is_gone() {
    let town = Town::new();
    let [ann, bob] = [1, 2].map(|seed| client(&town, seed));
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    assert_eq!(ready(bob.resolve(&name("shop"))), Ok(shop));
    let past = town.as_it_is(EAST);
    put(&ann, shop, "a", "pear").unwrap();
    let game = opens(&ann, "game").unwrap();
    put(&ann, game, "a", "pear").unwrap();

    goes_on(&town, past);
    let read = || ready(Direct::new(&ann).get(shop, b"a"));
    assert!(read().is_err(), "it is not led on yet");
    assert!(put(&ann, shop, "a", "plum").is_err());
    let steward = steward(&town);
    for tenant in [SHOP, Tenant::new(2)] {
        assert_eq!(
            ready(steward.lodging().lead_on(DIRECTORY, (tenant, NEAR))),
            Ok(()),
            "{tenant:?}"
        );
        let again = ready(steward.lodging().lead_on(DIRECTORY, (tenant, NEAR)));
        assert_eq!(again, Err(Unopened::Refused), "it is there");
    }
    run_errands(&town);
    let unsure = put(&ann, shop, "a", "plum");
    assert!(unsure.is_err(), "it may have been written: {unsure:?}");
    assert_eq!(get(&ann, shop, b"a").as_deref(), APPLE, "as it was then");
    put(&ann, shop, "a", "plum").unwrap();
    let bobs = get(&bob, shop, b"a");
    assert_eq!(bobs.as_deref(), Some(&b"plum"[..]), "a read is asked anew");

    // One that was opened since is there again, with nothing in it.
    assert_eq!(get(&ann, game, b"a"), None);
    put(&ann, game, "a", "apple").unwrap();
    let late = client(&town, 1);
    let found = ready(late.resolve(&name("game"))).unwrap();
    assert_eq!(get(&late, found, b"a").as_deref(), APPLE);
}

#[test]
fn a_space_that_came_since_is_lost_and_can_be_erased() {
    let town = Town::new();
    shares(&town, WEST);
    let ann = client(&town, 1);
    let shop = opens(&ann, "shop").unwrap();
    put(&ann, shop, "a", "apple").unwrap();
    let steward = steward(&town);
    let moves = |to| ready(steward.lodging().rehouse(&name("shop"), to));
    assert_eq!(moves(WEST), Ok(()));
    run_errands(&town);
    learn(&town, SHOP);
    let past = town.as_it_is(EAST);
    assert_eq!(moves(EAST), Ok(()));
    run_errands(&town);
    learn(&town, SHOP);
    goes_on(&town, past);
    assert_eq!(
        ready(steward.lodging().lead_on(DIRECTORY, (SHOP, NEAR))),
        Ok(())
    );
    let lost = |result: Result<(), Error>| {
        let why = format!("{result:?}");
        assert!(why.contains(super::LOST), "{why}");
    };
    lost(ready(Direct::new(&ann).get(shop, b"a")).map(drop));
    lost(put(&ann, shop, "a", "pear"));
    assert_eq!(ready(ann.lodging().erase(&name("shop"))), Ok(()));
    let late = client(&town, 1);
    assert_eq!(ready(late.resolve(&name("shop"))).ok(), None);
}

#[test]
fn a_space_whose_giver_is_gone_is_nowhere_until_the_other_tells() {
    for has_come in [false, true] {
        let town = Town::new();
        shares(&town, WEST);
        let ann = client(&town, 1);
        let shop = opens(&ann, "shop").unwrap();
        put(&ann, shop, "a", "apple").unwrap();
        let past = town.as_it_is(EAST);
        put(&ann, shop, "a", "pear").unwrap();
        asked(&town, &Ask::Move(SHOP, WEST));
        run_errands(&town);
        if has_come {
            land(&town, SHOP, [EAST, WEST]);
            let_go(&town, SHOP, [EAST, WEST]);
            land(&town, SHOP, [EAST, WEST]);
        }
        goes_on(&town, past);
        let bob = client(&town, 2);
        assert_eq!(
            ready(bob.lodging().lead_on(DIRECTORY, (SHOP, NEAR))),
            Ok(())
        );
        assert!(matches!(lists(&town, SHOP), (NEAR, Phase::Asking(_))));

        let late = client(&town, 1);
        assert!(ready(late.resolve(&name("shop"))).is_err());
        assert!(opens(&late, "shop").is_err());
        assert!(ready(late.lodging().tenancy(&name("shop"))).is_err());
        assert!(ready(Direct::new(&ann).get(shop, b"a")).is_err());
        assert!(put(&ann, shop, "a", "plum").is_err());

        let steward = steward(&town);
        let elsewhere = ready(steward.lodging().rehouse(&name("shop"), NEAR));
        assert_eq!(elsewhere, Err(Unopened::Refused), "not before it is known");
        assert_eq!(
            ready(steward.lodging().rehouse(&name("shop"), WEST)),
            Ok(())
        );
        assert_eq!(lists(&town, SHOP), (WEST, Phase::Open));
        let held = if has_come { PEAR } else { APPLE };
        let found = ready(late.resolve(&name("shop"))).unwrap();
        assert_eq!(get(&late, found, b"a").as_deref(), held, "{has_come}");
        put(&late, found, "a", "plum").unwrap();
    }
}

//= docs/backup.md#replace-a-shared-shard
//# One that had left is untouched, and its old copy on shard 93 is deleted.
#[test]
fn what_left_before_is_erased_where_the_shard_goes_on() {
    let town = Town::new();
    let ann = client(&town, 1);
    for one in ["shop", "game"] {
        let space = opens(&ann, one).unwrap();
        put(&ann, space, "a", "apple").unwrap();
    }
    shares(&town, WEST);
    let game = Tenant::new(2);
    let past = town.as_it_is(EAST);
    let steward = steward(&town);
    assert_eq!(
        ready(steward.lodging().rehouse(&name("shop"), WEST)),
        Ok(())
    );
    run_errands(&town);
    learn(&town, SHOP);
    goes_on(&town, past);
    assert_eq!(
        ready(steward.lodging().lead_on(DIRECTORY, (game, NEAR))),
        Ok(())
    );
    assert!(residence(&town, NEAR, SHOP).is_some(), "the archive did");
    let clear = |strays: &[Tenant]| ready(steward.lodging().clear(DIRECTORY, (NEAR, strays)));
    assert_eq!(clear(&[game]), Err(Unopened::Refused), "it is there");
    assert_eq!(clear(&[SHOP, Tenant::new(3)]), Ok(()));
    assert_eq!(residence(&town, NEAR, SHOP), None);
    assert!(residence(&town, NEAR, game).is_some());
    assert_eq!(clear(&[SHOP]), Ok(()), "nothing is left to erase");
    let shop = ready(ann.resolve(&name("shop"))).unwrap();
    assert_eq!(get(&ann, shop, b"a").as_deref(), APPLE);
}
