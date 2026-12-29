//! How a node takes guests: those that hold a key its operator does not
//! know.
//!
//! Anyone may be one, and mean harm, so what they take of the node is
//! bounded before they ask for it. However many there are, and whatever they
//! send, they hold so many connections, so much memory and so many cores at
//! most, and the nodes and clients the operator does know hold the rest. Of
//! that, what comes from one place holds a part, so that one guest does not
//! keep the others out.
//!
//! A guest asks only what the shards of the node's committees show one
//! ([`oleaph_client::admit_guest`]).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};
use std::num::NonZeroU32;
use std::sync::{Arc, Weak};
use std::thread::available_parallelism;
use std::time::Duration;

use oleaph_client::{Admitted, Introduction, Reply, Request};
use oleaph_codec::Reader;
use oleaph_crypto::{Chain, VerifyingKey};
use oleaph_storage::{Abort, Barred};
use parking_lot::Mutex;
use quinn::VarInt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use crate::Wall;
use crate::bft::Replicas;
use crate::connection::Channel;

/// How many bytes a guest may have sent on a connection that the node did
/// not read yet. Everyone's connection starts so, until the node knows whose
/// it is.
pub(crate) const UNREAD: VarInt = VarInt::from_u32(1 << 19);

/// How many bytes of answers the node holds on a connection to it until its
/// peer says they came: QUIC's usual.
pub(crate) const UNHEARD: u64 = 10_000_000;

/// How many requests of one connection are under way at once.
const REQUESTS: VarInt = VarInt::from_u32(32);

/// The longest request of a guest: more than the longest order, of 4 MiB,
/// and the proofs one may come with.
const LONGEST: usize = 8 << 20;

/// How many bytes of requests and answers all guests hold together.
const ROOM: usize = 512 << 20;

/// How many of those the guests from one place do: more than a space
/// holds, all of which one answer may tell.
const ROOM_EACH: usize = 64 << 20;

/// How many connections the guests from one place have.
const SEATS_EACH: usize = 32;

/// How many of one place shake hands at once, whoever they turn out to be.
const KNOCKS_EACH: usize = 16;

/// How many may shake hands before each has to show that it is where it says:
/// that takes it a round trip more.
const KNOCKS_UNSHOWN: usize = 64;

/// How long a request may take, from its first byte to when its answer has
/// arrived: an order may wait for its height for some of that.
const PATIENCE: Duration = Duration::from_secs(30);

/// How many guests a node takes, and what they hold of it.
#[derive(Debug)]
pub(crate) struct Guests {
    /// The connections left.
    seats: Arc<Semaphore>,
    /// The bytes left.
    room: Arc<Semaphore>,
    /// How many requests may be worked on: each takes a core.
    turns: Arc<Semaphore>,
    /// How many may shake hands unshown.
    knocks: Arc<Semaphore>,
    /// The places that someone is here from.
    places: Mutex<BTreeMap<Place, Weak<Lot>>>,
}

/// Where a guest comes from: an address of the fourth version of the
/// internet protocol, or the network of one of the sixth, all of whose
/// addresses are usually one party's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place(Ipv6Addr);

impl Place {
    fn of(address: IpAddr) -> Self {
        /// The bits that name a network.
        const NETWORK: u128 = u128::MAX << 64;
        match address.to_canonical() {
            IpAddr::V4(address) => Self(address.to_ipv6_mapped()),
            IpAddr::V6(address) => Self((address.to_bits() & NETWORK).into()),
        }
    }
}

/// What is left to those from one place.
#[derive(Debug)]
struct Lot {
    seats: Arc<Semaphore>,
    room: Arc<Semaphore>,
    knocks: Arc<Semaphore>,
}

impl Default for Lot {
    fn default() -> Self {
        let left = |most| Arc::new(Semaphore::new(most));
        Self {
            seats: left(SEATS_EACH),
            room: left(ROOM_EACH),
            knocks: left(KNOCKS_EACH),
        }
    }
}

/// Permission to shake hands, given back when it is dropped.
#[derive(Debug)]
pub(crate) struct Knock {
    /// None for one that showed where it is.
    unshown: Option<OwnedSemaphorePermit>,
    _each: OwnedSemaphorePermit,
    _lot: Arc<Lot>,
}

impl Guests {
    /// Those of a node that takes `most` connections of them.
    pub(crate) fn new(most: NonZeroU32) -> Self {
        let left = |count| Arc::new(Semaphore::new(count));
        let most = usize::try_from(most.get()).unwrap_or(usize::MAX);
        // The other half is for whoever the node knows, and for its shards.
        let cores = available_parallelism().map_or(1, usize::from);
        Self {
            seats: left(most.min(Semaphore::MAX_PERMITS)),
            room: left(ROOM),
            turns: left(cores.div_ceil(2)),
            knocks: left(KNOCKS_UNSHOWN),
            places: Mutex::default(),
        }
    }

    fn lot(&self, address: IpAddr) -> Arc<Lot> {
        let place = Place::of(address);
        let mut places = self.places.lock();
        if let Some(lot) = places.get(&place).and_then(Weak::upgrade) {
            return lot;
        }
        places.retain(|_, lot| lot.strong_count() > 0);
        let lot = Arc::new(Lot::default());
        let _gone = places.insert(place, Arc::downgrade(&lot));
        lot
    }

    /// Lets whoever sent `incoming` shake hands, unless too many from its
    /// place do, or it is yet to show that it is there.
    pub(crate) fn knock(&self, incoming: quinn::Incoming) -> Option<(quinn::Incoming, Knock)> {
        let lot = self.lot(incoming.remote_address().ip());
        let Ok(each) = Arc::clone(&lot.knocks).try_acquire_owned() else {
            incoming.refuse();
            return None;
        };
        let mut knock = Knock {
            unshown: None,
            _each: each,
            _lot: lot,
        };
        if !incoming.remote_address_validated() {
            knock.unshown = Arc::clone(&self.knocks).try_acquire_owned().ok();
            if knock.unshown.is_none() {
                let _asked = incoming.retry();
                return None;
            }
        }
        Some((incoming, knock))
    }

    /// Takes who holds `key`, on `connection`, as a guest, if there is a seat
    /// left.
    pub(crate) fn seat(
        self: &Arc<Self>,
        connection: &quinn::Connection,
        key: Arc<VerifyingKey>,
    ) -> Option<Guest> {
        let visit = self.visit(connection.remote_address().ip())?;
        connection.set_max_concurrent_bi_streams(REQUESTS);
        Some(Guest {
            key,
            visit,
            chain: Mutex::default(),
        })
    }

    fn visit(self: &Arc<Self>, address: IpAddr) -> Option<Visit> {
        let lot = self.lot(address);
        Some(Visit {
            _each: Arc::clone(&lot.seats).try_acquire_owned().ok()?,
            _seat: Arc::clone(&self.seats).try_acquire_owned().ok()?,
            lot,
            guests: Arc::clone(self),
        })
    }
}

/// A guest's stay, and what it may take meanwhile.
#[derive(Debug)]
struct Visit {
    guests: Arc<Guests>,
    lot: Arc<Lot>,
    _each: OwnedSemaphorePermit,
    _seat: OwnedSemaphorePermit,
}

/// The room some bytes of a guest take, of what is left to all and to those
/// from its place: given back when it is dropped.
#[derive(Debug)]
struct Room {
    all: OwnedSemaphorePermit,
    each: OwnedSemaphorePermit,
}

impl Room {
    /// Both as one.
    fn and(mut self, other: Self) -> Self {
        self.all.merge(other.all);
        self.each.merge(other.each);
        self
    }
}

impl Visit {
    /// Room for `bytes`, once there is.
    async fn room(&self, bytes: usize) -> Option<Room> {
        let permits = u32::try_from(bytes).ok()?;
        // Its own first, so that it holds nothing of the others' as it waits
        // for those from its place.
        let each = Arc::clone(&self.lot.room).acquire_many_owned(permits);
        let each = each.await.ok()?;
        let all = Arc::clone(&self.guests.room).acquire_many_owned(permits);
        let all = all.await.ok()?;
        Some(Room { all, each })
    }

    /// Room for `bytes`, if there is now.
    fn room_now(&self, bytes: usize) -> Option<Room> {
        let permits = u32::try_from(bytes).ok()?;
        let each = Arc::clone(&self.lot.room).try_acquire_many_owned(permits);
        let all = Arc::clone(&self.guests.room).try_acquire_many_owned(permits);
        Some(Room {
            each: each.ok()?,
            all: all.ok()?,
        })
    }
}

/// The bytes of a request, and the room they take.
#[derive(Debug, Default)]
struct Asked {
    bytes: Vec<u8>,
    room: Option<Room>,
}

/// Who a guest is: the connection's key, and whom it showed it speaks for.
#[derive(Debug)]
pub(crate) struct Guest {
    key: Arc<VerifyingKey>,
    visit: Visit,
    /// The chain whose last key said that the holder of `key` speaks for it.
    chain: Mutex<Option<Arc<Chain>>>,
}

impl Guest {
    /// Reads one request on `recv` and answers it on `send`, from the
    /// replicas of `committees`. One that takes too much, or too long, is
    /// not answered.
    pub(crate) async fn host(
        self: Arc<Self>,
        send: quinn::SendStream,
        recv: quinn::RecvStream,
        committees: Replicas,
    ) {
        let _late = timeout(PATIENCE, self.hosted(send, recv, &committees)).await;
    }

    async fn hosted(
        &self,
        mut send: quinn::SendStream,
        recv: quinn::RecvStream,
        committees: &Replicas,
    ) -> Option<()> {
        let asked = self.request(recv).await?;
        let reply = self.answer(&asked.bytes, committees).await?;
        drop(asked);
        let _told = self.visit.room_now(reply.len())?;
        send.write_chunk(reply.into()).await.ok()?;
        send.finish().ok()?;
        // What was not acknowledged yet is still held.
        let _arrived = send.stopped().await;
        Some(())
    }

    /// The request on `recv`.
    async fn request(&self, mut recv: quinn::RecvStream) -> Option<Asked> {
        let mut asked = Asked::default();
        loop {
            let chunk = recv.read_chunk(usize::MAX, true).await.ok()?;
            let Some(chunk) = chunk.map(|chunk| chunk.bytes) else {
                return Some(asked);
            };
            let _left = LONGEST
                .checked_sub(asked.bytes.len())?
                .checked_sub(chunk.len())?;
            let room = self.visit.room(chunk.len()).await?;
            asked.room = Some(match asked.room.take() {
                Some(held) => held.and(room),
                None => room,
            });
            asked.bytes.extend_from_slice(&chunk);
        }
    }

    /// The answer to the request of `bytes`, as it encodes: none to what is
    /// no request.
    async fn answer(&self, bytes: &[u8], committees: &Replicas) -> Option<Vec<u8>> {
        let turn = Arc::clone(&self.visit.guests.turns).acquire_owned();
        let turn = turn.await.ok()?;
        let request = match Channel::split(bytes)? {
            (Channel::Introduced, bytes) => {
                let (introduction, request) = introduced(bytes)?;
                self.meet(introduction);
                request
            }
            (Channel::Client, request) => request,
            _ => return None,
        };
        let Request::Shard(shard, call) = Request::decode(request).ok()? else {
            return Reply::Refused(Abort::Barred(Barred::Unallowed))
                .encode()
                .ok();
        };
        let chain = self.chain.lock().clone();
        let reply = match committees.admit(shard, chain.as_deref(), call) {
            Ok((replica, Admitted::Waits(call))) => {
                drop(turn);
                oleaph_client::answer_bft(&replica, call, &Wall).await
            }
            Ok((replica, Admitted::Reads(call))) => {
                let reply = oleaph_client::answer_bft(&replica, call, &Wall).await;
                let encoded = reply.encode().ok();
                drop(turn);
                return encoded;
            }
            Ok(_) => Reply::NoReplica,
            Err(told) => told,
        };
        reply.encode().ok()
    }

    /// Takes the word of `introduction` for whom the guest speaks for, if it
    /// is of the key it holds.
    fn meet(&self, introduction: Introduction) {
        if let Some(chain) = introduction.of(&self.key) {
            *self.chain.lock() = Some(Arc::new(chain));
        }
    }
}

/// The introduction that `bytes` start with, and the request after it.
pub(crate) fn introduced(bytes: &[u8]) -> Option<(Introduction, &[u8])> {
    let mut reader = Reader::new(bytes);
    let introduction = Introduction::decode(&mut reader).ok()?;
    Some((introduction, reader.rest()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_crypto::NodeSecret;
    use oleaph_raft::{Member, NodeId, Settings};
    use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
    use tokio::time::timeout;

    use super::{Guests, KNOCKS_UNSHOWN, LONGEST, Place, Room};
    use crate::roster::{Roster, Strangers};
    use crate::tls::Identity;
    use crate::{Endpoint, Store};

    /// What docs/shared-shards.md says that the guests from one place hold.
    const ROOM_EACH: usize = 64 << 20;

    fn guests(most: u32) -> Arc<Guests> {
        Arc::new(Guests::new(NonZeroU32::new(most).unwrap()))
    }

    //= docs/shared-shards.md#set-it-up
    //# One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB.
    #[test]
    fn those_of_one_network_are_from_one_place() {
        let place = |address: &str| Place::of(address.parse().unwrap());
        assert_eq!(place("192.0.2.1"), place("::ffff:192.0.2.1"), "mapped");
        assert_ne!(place("192.0.2.1"), place("192.0.2.2"));
        assert_eq!(place("2001:db8:0:1::1"), place("2001:db8:0:1:f::2"));
        assert_ne!(place("2001:db8:0:1::1"), place("2001:db8:0:2::1"));
    }

    //= docs/shared-shards.md#set-it-up
    //# They then accept up to `<n>` connections from clients whose keys they
    //# do not know.
    //= docs/shared-shards.md#set-it-up
    //# One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB.
    #[test]
    fn so_many_are_taken_and_so_many_from_one_place() {
        let few = guests(2);
        let [one, other] = ["192.0.2.1", "192.0.2.2"].map(|address| address.parse().unwrap());
        let first = few.visit(one).unwrap();
        let second = few.visit(other).unwrap();
        assert!(few.visit(one).is_none(), "no seat");
        drop(second);
        assert!(few.visit(one).is_some(), "one left");
        drop(first);
        assert_eq!(few.seats.available_permits(), 2, "all left");

        let many = guests(1000);
        let seated: Vec<_> = (0..=32).map(|_| many.visit(one)).collect();
        let left_out = seated.iter().position(Option::is_none);
        assert_eq!(left_out, Some(32), "too many from there");
        assert!(many.visit(other).is_some(), "but from elsewhere");
        drop(seated);
    }

    #[test]
    fn a_place_is_forgotten_once_no_one_is_here_from_it() {
        let guests = guests(9);
        for last in 1..=9_u8 {
            drop(guests.visit([192, 0, 2, last].into()));
        }
        assert_eq!(guests.places.lock().len(), 1, "but the last");

        let here = guests.lot([192, 0, 2, 1].into());
        let _elsewhere = guests.lot([192, 0, 2, 2].into());
        let again = guests.lot([192, 0, 2, 1].into());
        assert!(Arc::ptr_eq(&here, &again), "while one is here");
    }

    /// A visit from the `last`th address of a network, and room for `bytes`
    /// if there is.
    fn holding(guests: &Arc<Guests>, last: usize, bytes: usize) -> Option<Room> {
        let from = [192, 0, 2, u8::try_from(last).unwrap()];
        guests.visit(from.into())?.room_now(bytes)
    }

    //= docs/shared-shards.md#set-it-up
    //# All guests together get at most 512 MiB of memory
    #[test]
    fn what_guests_hold_is_bounded_together() {
        let guests = guests(100);
        let places = 8;
        let held: Vec<_> = (0..places)
            .map(|last| holding(&guests, last, ROOM_EACH))
            .collect();
        assert!(held.iter().all(Option::is_some), "each its part");
        assert!(holding(&guests, places, 1).is_none(), "all they may");
        drop(held);
        assert!(holding(&guests, places, LONGEST).is_some(), "given back");
    }

    //= docs/shared-shards.md#set-it-up
    //# and half of the cores
    #[test]
    fn guests_are_worked_for_on_half_of_the_cores() {
        let cores = std::thread::available_parallelism().unwrap().get();
        assert_eq!(guests(1).turns.available_permits(), cores.div_ceil(2));
    }

    //= docs/shared-shards.md#set-it-up
    //# One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB.
    #[tokio::test]
    async fn what_those_of_one_place_hold_is_bounded() {
        let guests = guests(100);
        let visit = guests.visit([192, 0, 2, 1].into()).unwrap();
        let part = async |bytes| {
            let room = timeout(Duration::from_secs(5), visit.room(bytes)).await;
            room.expect("there is room").unwrap()
        };
        let whole = part(1).await.and(part(ROOM_EACH - 1).await);
        assert!(visit.room_now(1).is_none(), "all it may");
        assert!(holding(&guests, 2, 1).is_some(), "others may");
        assert!(
            timeout(Duration::from_millis(10), visit.room(1))
                .await
                .is_err(),
            "until some is given back"
        );
        drop(whole);
        let left = [&guests.room, &visit.lot.room].map(|room| room.available_permits());
        drop(visit);
        assert_eq!(left, [512 << 20, ROOM_EACH], "all given back");
    }

    #[tokio::test]
    async fn one_shows_that_it_is_there_first_while_many_who_did_not_shake_hands() {
        let here = "127.0.0.1:0".parse().unwrap();
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let identity = Identity::new(member.secret()).unwrap();
        let bound = Endpoint::bind(here, member.secret(), BTreeMap::new()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(bound.local_addr().unwrap());
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, bound.transport()).unwrap();
        let memberships = store.inbox().memberships();
        let known = (Vec::new(), Strangers::Guests);
        let roster = Roster::new(BTreeMap::new(), memberships, None, known);
        let tls = QuicServerConfig::try_from(identity.server(Arc::new(roster)).unwrap());
        let serves = quinn::ServerConfig::with_crypto(Arc::new(tls.unwrap()));
        let node = quinn::Endpoint::server(serves, here).unwrap();
        let client = quinn::Endpoint::client(here).unwrap();
        let trusting = identity.client(&identity.key().unwrap()).unwrap();
        let trusting = QuicClientConfig::try_from(trusting).unwrap();
        let config = quinn::ClientConfig::new(Arc::new(trusting));
        let comes = || {
            let to = node.local_addr().unwrap();
            client.connect_with(config.clone(), to, "oleaph").unwrap()
        };
        let guests = guests(9);
        let knocks = async || {
            let incoming = timeout(Duration::from_secs(5), node.accept()).await;
            guests.knock(incoming.expect("it comes").unwrap())
        };

        let _first = comes();
        let (_incoming, knock) = knocks().await.expect("few do");
        assert!(knock.unshown.is_some(), "it is counted");
        assert_eq!(guests.knocks.available_permits(), KNOCKS_UNSHOWN - 1);
        drop(knock);

        let many = u32::try_from(KNOCKS_UNSHOWN).unwrap();
        let _many = guests.knocks.try_acquire_many(many).unwrap();
        let _second = comes();
        assert!(knocks().await.is_none(), "it is asked to");
        let (_shown, there) = knocks().await.expect("it did");
        assert!(there.unshown.is_none(), "it is not one of them");
    }
}
