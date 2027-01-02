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
//! ([`oleaph_client::admit_guest`]), and for what the apps logged that it looks
//! after.

use std::collections::BTreeMap;
use std::future::pending;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::{Arc, Weak};
use std::thread::available_parallelism;
use std::time::Duration;

use oleaph_client::{Admitted, Call, Introduction, Reply, Request};
use oleaph_codec::Reader;
use oleaph_crypto::{Chain, VerifyingKey};
use oleaph_doors::Network;
use oleaph_doors::senders::{Act, Senders};
use oleaph_release::Speech;
use oleaph_storage::{Abort, Barred};
use parking_lot::Mutex;
use quinn::VarInt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use crate::Wall;
use crate::bft::Replicas;
use crate::connection::Channel;
use crate::given::{Asker, Logging, logged};
use crate::wall::while_there;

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

/// The longest question of a guest for what an app logged, with its word on whom
/// it speaks for: what it looks for is compared with all that is there.
const QUESTION: usize = 64 << 10;

/// How many connections the guests from one place have.
const SEATS_EACH: usize = 32;

/// How many letters of guests are worked on at once, and how many bytes they
/// hold of what all do.
const LETTERS: usize = 1024;
const ROOM_LETTERS: usize = ROOM >> 1;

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
    /// What is left to those whose letters nodes pass on, which see to it that
    /// none from one place takes too much.
    written: Arc<Lot>,
    /// The places that someone is here from, this machine among them.
    places: Mutex<BTreeMap<Option<Network>, Weak<Lot>>>,
}

/// What is left to those from one place.
#[derive(Debug)]
struct Lot {
    seats: Arc<Semaphore>,
    room: Arc<Semaphore>,
}

impl Lot {
    /// So many `seats`, and so many bytes of `room`.
    fn of(seats: usize, room: usize) -> Self {
        let left = |most| Arc::new(Semaphore::new(most));
        Self {
            seats: left(seats),
            room: left(room),
        }
    }
}

impl Default for Lot {
    fn default() -> Self {
        Self::of(SEATS_EACH, ROOM_EACH)
    }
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
            written: Arc::new(Lot::of(LETTERS, ROOM_LETTERS)),
            places: Mutex::default(),
        }
    }

    fn lot(&self, address: IpAddr) -> Arc<Lot> {
        let place = Network::of(address);
        let mut places = self.places.lock();
        if let Some(lot) = places.get(&place).and_then(Weak::upgrade) {
            return lot;
        }
        places.retain(|_, lot| lot.strong_count() > 0);
        let lot = Arc::new(Lot::default());
        let _gone = places.insert(place, Arc::downgrade(&lot));
        lot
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
        self.visit_of(Network::of(address), self.lot(address))
    }

    /// Takes who holds `key` and speaks for whom `chain` does, for as long as one
    /// letter of theirs is worked on, which another node passed on.
    pub(crate) fn writes(self: &Arc<Self>, key: VerifyingKey, chain: Chain) -> Option<Guest> {
        Some(Guest {
            key: Arc::new(key),
            visit: self.visit_of(None, Arc::clone(&self.written))?,
            chain: Mutex::new(Some(Arc::new(chain))),
        })
    }

    fn visit_of(self: &Arc<Self>, network: Option<Network>, lot: Arc<Lot>) -> Option<Visit> {
        Some(Visit {
            network,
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
    /// Where the guest comes from.
    network: Option<Network>,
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
    /// Puts on record that the guest did `act`.
    fn count(&self, act: Act) {
        Senders::here().count(self.network, act);
    }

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

/// What of a node answers its guests.
#[derive(Debug)]
pub(crate) struct Hosting {
    committees: Replicas,
    logging: Option<Arc<dyn Logging>>,
}

impl Hosting {
    /// The replicas of `committees`, and what finds what their apps logged.
    pub(crate) const fn new(committees: Replicas, logging: Option<Arc<dyn Logging>>) -> Self {
        Self {
            committees,
            logging,
        }
    }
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
    /// Reads one request on `recv` and answers it on `send`, by what is
    /// `hosting` it. One that takes too much, or too long, is
    /// not answered.
    pub(crate) async fn host(
        self: Arc<Self>,
        streams: (quinn::SendStream, quinn::RecvStream),
        speech: Speech,
        hosting: Hosting,
    ) {
        let _late = timeout(PATIENCE, self.hosted(streams, speech, &hosting)).await;
    }

    async fn hosted(
        &self,
        (mut send, recv): (quinn::SendStream, quinn::RecvStream),
        speech: Speech,
        hosting: &Hosting,
    ) -> Option<()> {
        self.visit.count(Act::Request);
        let asked = self.request(recv).await?;
        let gone = send.stopped();
        let reply = self.answer(speech, (&asked.bytes, gone), hosting).await?;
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
    /// no request, nor to what only reads once the guest is `gone`.
    async fn answer(
        &self,
        speech: Speech,
        (bytes, gone): (&[u8], impl Future),
        hosting: &Hosting,
    ) -> Option<Vec<u8>> {
        let turn = Arc::clone(&self.visit.guests.turns).acquire_owned();
        let turn = turn.await.ok()?;
        let request = match Channel::split(speech, bytes)? {
            (Channel::Introduced, bytes) => {
                let (introduction, request) = introduced(bytes)?;
                self.meet(introduction);
                request
            }
            (Channel::Client, request) => request,
            (Channel::Logs, question) if question.len() <= QUESTION => {
                let who = |word: &[u8]| self.asker(word);
                let told = logged(hosting.logging.clone(), question, who).await;
                drop(turn);
                return Some(told);
            }
            _ => return None,
        };
        self.told(request, turn, hosting, gone).await
    }

    /// What is answered to the letter in which the guest asks `request`.
    pub(crate) async fn written(&self, request: &[u8], committees: Replicas) -> Option<Vec<u8>> {
        let hosting = Hosting::new(committees, None);
        let answer = async {
            let _asked = self.visit.room(request.len()).await?;
            let turn = Arc::clone(&self.visit.guests.turns).acquire_owned();
            self.told(request, turn.await.ok()?, &hosting, pending::<()>())
                .await
        };
        timeout(PATIENCE, answer).await.ok().flatten()
    }

    /// The reply to `request`, as it encodes, which is worked on by `turn`:
    /// none to what only reads once the guest is `gone`.
    async fn told(
        &self,
        request: &[u8],
        turn: OwnedSemaphorePermit,
        hosting: &Hosting,
        gone: impl Future,
    ) -> Option<Vec<u8>> {
        let Request::Shard(shard, call) = Request::decode(request).ok()? else {
            return Reply::Refused(Abort::Barred(Barred::Unallowed))
                .encode()
                .ok();
        };
        let chain = self.chain.lock().clone();
        let submits = matches!(call, Call::Submit(_));
        let reply = match hosting.committees.admit(shard, chain.as_deref(), call) {
            Ok((replica, Admitted::Waits(call))) => {
                drop(turn);
                Box::pin(oleaph_client::answer_bft(&replica, call, &Wall)).await
            }
            Ok((replica, Admitted::Reads(call))) => {
                let reply = Box::pin(oleaph_client::answer_bft(&replica, call, &Wall));
                let encoded = while_there(reply, gone).await?.encode().ok();
                drop(turn);
                return encoded;
            }
            Ok(_) => Reply::NoReplica,
            Err(told) => {
                if submits && matches!(told, Reply::Refused(_)) {
                    // Its signature is not of whom it says.
                    self.visit.count(Act::Failure);
                }
                told
            }
        };
        reply.encode().ok()
    }

    /// Who asks for logs with `word` on whom it speaks for.
    fn asker(&self, word: &[u8]) -> Asker {
        Asker::Client(Arc::clone(&self.key), spoken_for(word, &self.key))
    }

    /// Takes the word of `introduction` for whom the guest speaks for, if it
    /// is of the key it holds.
    fn meet(&self, introduction: Introduction) {
        match introduction.of(&self.key) {
            Some(chain) => *self.chain.lock() = Some(Arc::new(chain)),
            None => self.visit.count(Act::Failure),
        }
    }
}

/// The introduction that `bytes` start with, and the request after it.
pub(crate) fn introduced(bytes: &[u8]) -> Option<(Introduction, &[u8])> {
    let mut reader = Reader::new(bytes);
    let introduction = Introduction::decode(&mut reader).ok()?;
    Some((introduction, reader.rest()))
}

/// The chain that `word`, an introduction of the holder of `key`, shows, if it
/// is one.
pub(crate) fn spoken_for(word: &[u8], key: &VerifyingKey) -> Option<Box<Chain>> {
    let (shown, _) = introduced(word)?;
    shown.of(key).map(Box::new)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::time::timeout;

    use super::{Guests, LONGEST, Room};

    /// What docs/shared-shards.md says that the guests from one place hold.
    const ROOM_EACH: usize = 64 << 20;

    fn guests(most: u32) -> Arc<Guests> {
        Arc::new(Guests::new(NonZeroU32::new(most).unwrap()))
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
}
