//! Writes to one shard that come while the client signs others wait for
//! the signature, and go together under the next one.
//!
//! Signing an ingress costs a gateway more than all else it does for a
//! write, and checking it costs each member as much. A client signs one
//! batch for a shard at a time: the writes that come meanwhile queue, and
//! once it signed, the first of them signs the rest as one
//! [`SignedBatch`](oleaph_bft::SignedBatch), up to its most. A write that
//! finds no signing under way goes at once, alone: a client that writes
//! slower than it signs waits for nothing, and one that writes faster
//! signs, and its members check, once a batch.
//!
//! The write that signs a batch hands it to the committee, waits until
//! each ingress settles, and tells the others what became of theirs.
//!
//! While [`SOME`] batches for a shard are on their way, the next waits
//! until it is full or one of them lands, as Nagle's algorithm (RFC 896)
//! has a short packet wait for an acknowledgement. A signature takes as
//! many bytes as dozens of small writes, on the wire and on each member's
//! disk, and does not compress.
//!
//! How the writes gather for a batch goes by how long they take to settle
//! ([`Pace`]). Gathered [little](Gather::Little), a batch of [`ENOUGH`]
//! writes goes at once. Gathered [much](Gather::Much), the next waits
//! while [`FEW`] are on their way, until it is as full as may be, and for
//! [`PATIENCE`] at most while fewer than [`SOME`] are, lest batches a
//! lost member holds keep it.
//!
//! At most [`FLYING`] batches, full ones too, are on their way at once:
//! under a load the committee does not keep up with, the writes queue
//! here rather than multiply the batches there.

mod pace;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures_channel::oneshot;
use futures_util::future::{Either, select};
use oleaph_bft::SignedBatch;
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

use self::pace::{Gather, Landed, Pace, Settled};
use crate::remote::Reply;
use crate::shards::time::Time;

/// How many batches for one shard are on their way before the next waits
/// for more writes, gathered [`Gather::Much`].
const FEW: usize = 4;

/// How many batches for one shard are on their way before the next waits
/// for more writes, gathered [`Gather::Little`] or for
/// [`PATIENCE`].
const SOME: usize = 16;

/// How many writes gathered [`Gather::Little`] make a batch that goes
/// without waiting for more: enough that its signature is a small part of it.
const ENOUGH: usize = 64;

/// How long a write gathered [`Gather::Much`] waits for others while fewer
/// than [`SOME`] batches are on their way.
const PATIENCE: Duration = Duration::from_millis(4);

/// How many batches for one shard are on their way at once, at most.
pub(crate) const FLYING: usize = 128;

/// The writes waiting to be signed, for each shard a client writes to.
#[derive(Debug, Default)]
pub(crate) struct Batching {
    shards: Shards,
}

/// Each shard's queue, shared with the [`Lead`]s handed out for them.
type Shards = Arc<Mutex<BTreeMap<ShardId, Queue>>>;

/// A shard's writes waiting to be signed.
#[derive(Debug, Default)]
struct Queue {
    /// Whether a write signs a batch for the shard now.
    signing: Signing,
    /// How many batches signed for the shard are on their way.
    flying: usize,
    waiting: VecDeque<Waiter>,
    /// How many batches took their writes from the queue: which of them
    /// the writes waiting are for.
    taken: Taken,
    /// Whether the writes waiting have waited for [`PATIENCE`].
    wait: Wait,
    /// How long the batches that landed took.
    pace: Pace,
}

/// How many batches a queue's writes went in.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Taken(u64);

/// How long the writes in a queue have waited.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Wait {
    #[default]
    Short,
    Long,
}

impl Queue {
    /// Whether a write may sign a batch now: none signs, and few enough
    /// are on their way, or fewer than [`FLYING`] and the batch is large
    /// enough.
    fn open(&self) -> bool {
        let gather = self.pace.gather();
        let most = match (gather, self.wait) {
            (Gather::Much, Wait::Short) => FEW,
            (Gather::Little, _) | (_, Wait::Long) => SOME,
        };
        let large = || match gather {
            Gather::Little => self.waiting.len() >= ENOUGH || self.full(),
            Gather::Much => self.full(),
        };
        self.signing == Signing::Idle && (self.flying < most || (self.flying < FLYING && large()))
    }

    /// The first `count` writes waiting, for a batch of their own. Any
    /// left did not fit, and go as soon as they may.
    fn take(&mut self, count: usize) -> Vec<Waiter> {
        let taken = self.waiting.drain(..count).collect();
        self.taken = Taken(self.taken.0.wrapping_add(1));
        self.wait = if self.waiting.is_empty() {
            Wait::Short
        } else {
            Wait::Long
        };
        taken
    }

    /// Whether the writes waiting fill a batch: not even an empty one
    /// would go with them.
    fn full(&self) -> bool {
        let lengths = self.waiting.iter().map(|each| each.command.len());
        SignedBatch::share(lengths.chain([0])) <= self.waiting.len()
    }

    /// Hands the signing to the first write still waiting, if a batch may
    /// sign now: the [`Lead`] it gets gives the signing back however the
    /// write ends, even unheard. `shards` holds this queue, as `shard`'s,
    /// and is locked meanwhile.
    fn hand_on(&mut self, shards: &Shards, shard: ShardId) {
        if !self.open() {
            return;
        }
        while let Some(Waiter {
            command,
            since,
            turn,
        }) = self.waiting.pop_front()
        {
            let lead = Lead {
                shards: Some(Arc::clone(shards)),
                shard,
                since,
            };
            match turn.send(Turn::Lead(command, lead)) {
                Ok(()) => {
                    self.signing = Signing::Busy;
                    return;
                }
                // A write no longer waiting cannot sign: the next one does.
                Err(unheard) => unheard.disown(),
            }
        }
    }
}

/// Whether a write signs a batch for a shard now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Signing {
    #[default]
    Idle,
    Busy,
}

/// A write waiting to be signed: its command, as it encodes, and where to
/// tell it its turn.
#[derive(Debug)]
pub(crate) struct Waiter {
    command: Vec<u8>,
    /// When it joined.
    since: Deadline,
    turn: oneshot::Sender<Turn>,
}

impl Waiter {
    /// The command, as it encodes.
    pub(crate) fn command(&self) -> &[u8] {
        &self.command
    }

    /// Tells the write what became of it: `None` when that is unknown.
    pub(crate) fn tell(self, reply: Option<Reply>) {
        // A write no longer waiting is told nothing.
        let _unheard = self.turn.send(Turn::Told(reply));
    }
}

/// What a waiting write is told.
#[derive(Debug)]
pub(crate) enum Turn {
    /// To sign the writes waiting with its own, as it carries back, under
    /// the signing it holds.
    Lead(Vec<u8>, Lead),
    /// What became of it, once another signed it: `None` when that is
    /// unknown.
    Told(Option<Reply>),
}

impl Turn {
    /// Lets go of a turn no write heard, without giving back a signing it
    /// never took: the queue, locked, hands it to the next write instead.
    fn disown(self) {
        if let Self::Lead(_command, mut lead) = self {
            let _never = lead.shards.take();
        }
    }
}

/// How a write joins its shard's queue.
#[derive(Debug)]
pub(crate) enum Joined {
    /// None signs for the shard: it signs, its own command first, under
    /// the signing it holds.
    Lead(Vec<u8>, Lead),
    /// The first to wait for the next batch: it waits for its turn, and
    /// with no more than some patience ([`Batching::patient`]).
    First(oneshot::Receiver<Turn>, Taken),
    /// Others wait before it: it waits for its turn.
    Wait(oneshot::Receiver<Turn>),
}

impl Batching {
    /// Joins `command`, a write to `shard`, to the shard's queue.
    pub(crate) fn join(&self, shard: ShardId, command: Vec<u8>, now: Deadline) -> Joined {
        let mut shards = self.shards.lock();
        let queue = shards.entry(shard).or_default();
        if queue.open() {
            queue.signing = Signing::Busy;
            drop(shards);
            let lead = Lead {
                shards: Some(Arc::clone(&self.shards)),
                shard,
                since: now,
            };
            return Joined::Lead(command, lead);
        }
        let (turn, told) = oneshot::channel();
        let first = queue.waiting.is_empty().then_some(queue.taken);
        queue.waiting.push_back(Waiter {
            command,
            since: now,
            turn,
        });
        // It may be the one that fills the batch.
        queue.hand_on(&self.shards, shard);
        drop(shards);
        match first {
            Some(taken) => Joined::First(told, taken),
            None => Joined::Wait(told),
        }
    }

    /// Waits for the `turn` of the first write to wait for `shard` since
    /// `taken`, and has those waiting go with it once it waited for
    /// [`PATIENCE`].
    pub(crate) async fn patient(
        &self,
        time: &impl Time,
        shard: ShardId,
        (turn, taken): (oneshot::Receiver<Turn>, Taken),
    ) -> Option<Turn> {
        let paused = std::pin::pin!(time.pause(PATIENCE));
        match select(turn, paused).await {
            Either::Left((turn, _paused)) => turn.ok(),
            Either::Right(((), turn)) => {
                self.waited(shard, taken);
                turn.await.ok()
            }
        }
    }

    /// Notes that the first write to wait for `shard` since `taken` waited
    /// for [`PATIENCE`]: those waiting with it go once [`SOME`] batches
    /// are not on their way, unless they went meanwhile.
    fn waited(&self, shard: ShardId, taken: Taken) {
        let mut shards = self.shards.lock();
        if let Some(queue) = shards.get_mut(&shard).filter(|queue| queue.taken == taken) {
            queue.wait = Wait::Long;
            queue.hand_on(&self.shards, shard);
        }
    }

    /// The first writes that wait for the signing of `shard` that a write
    /// holds as `lead`, as many as `fitting` says of their commands' lengths,
    /// and the batch's flight to `committee`, which takes off `now`: the
    /// signing goes on when `lead` drops, and the batch lands when
    /// [`Flight`] does.
    pub(crate) fn lead<'batching>(
        &'batching self,
        lead: &Lead,
        (committee, now): (&'batching BTreeSet<NodeId>, Deadline),
        fitting: impl FnOnce(&mut dyn Iterator<Item = usize>) -> usize,
    ) -> (Flight<'batching>, Vec<Waiter>) {
        let shard = lead.shard;
        let taken = self
            .shards
            .lock()
            .get_mut(&shard)
            .map_or_else(Vec::new, |queue| {
                queue.flying = queue.flying.saturating_add(1);
                queue.pace.toward(committee);
                let mut lengths = queue.waiting.iter().map(|each| each.command.len());
                let count = fitting(&mut lengths).min(queue.waiting.len());
                queue.take(count)
            });
        let joined = std::iter::once(lead.since).chain(taken.iter().map(|each| each.since));
        let waited = joined
            .map(|since| Settled::once(now.nanos().saturating_sub(since.nanos())))
            .fold(Settled::default(), Settled::and);
        (
            Flight {
                batching: self,
                shard,
                committee,
                since: now,
                waited,
            },
            taken,
        )
    }
}

/// Ends the signing for `shard`, or the flight of one of its batches, as
/// `ended` does, and hands the signing on to the first write waiting if a
/// batch may sign now.
fn end(shards: &Shards, shard: ShardId, ended: impl FnOnce(&mut Queue)) {
    let mut locked = shards.lock();
    if let Some(queue) = locked.get_mut(&shard) {
        ended(queue);
        queue.hand_on(shards, shard);
    }
    drop(locked);
}

/// Lets whatever else is ready run once: a future pending once, which
/// wakes itself.
pub(crate) fn yielded() -> impl Future<Output = ()> {
    let mut once = Once::Pending;
    std::future::poll_fn(move |context| match once {
        Once::Pending => {
            once = Once::Ready;
            context.waker().wake_by_ref();
            Poll::Pending
        }
        Once::Ready => Poll::Ready(()),
    })
}

/// Whether [`yielded`] let the others run yet.
#[derive(Debug, Clone, Copy)]
enum Once {
    Pending,
    Ready,
}

/// The signing of a batch for a shard, which goes on to the next write
/// waiting once dropped: once signed, or when the write that signs is
/// given up, at any point from the moment the signing was its own, even
/// before it heard so.
#[derive(Debug)]
pub(crate) struct Lead {
    /// The queues, until the signing is given back.
    shards: Option<Shards>,
    shard: ShardId,
    /// When the write that signs joined.
    since: Deadline,
}

impl Drop for Lead {
    fn drop(&mut self) {
        if let Some(shards) = self.shards.take() {
            end(&shards, self.shard, |queue| queue.signing = Signing::Idle);
        }
    }
}

/// A batch for a shard on its way, which lands once dropped: once each of
/// its writes settled, or when the write that signed it is given up.
#[derive(Debug)]
pub(crate) struct Flight<'batching> {
    batching: &'batching Batching,
    shard: ShardId,
    /// The committee it went to, and when.
    committee: &'batching BTreeSet<NodeId>,
    since: Deadline,
    /// How long its writes had waited then.
    waited: Settled,
}

impl Flight<'_> {
    /// Lands `now`, each of its writes settled: how long it took tells
    /// how the committee keeps up. One given up tells nothing.
    pub(crate) fn land(self, now: Deadline) {
        let took = now.nanos().checked_sub(self.since.nanos());
        let mut shards = self.batching.shards.lock();
        if let Some(took) = took
            && let Some(queue) = shards.get_mut(&self.shard)
            && queue.pace.is_of(self.committee)
        {
            queue
                .pace
                .note(Landed::new(self.since.nanos(), took, self.waited));
        }
        // It lands as it drops, which takes the lock again.
        drop(shards);
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        end(&self.batching.shards, self.shard, |queue| {
            queue.flying = queue.flying.saturating_sub(1);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use futures_util::FutureExt as _;
    use oleaph_consensus::NodeId;
    use oleaph_storage::Deadline;

    use super::{
        Batching, ENOUGH, FEW, FLYING, Flight, Gather, Joined, Lead, Pace, SOME, Settled,
        SignedBatch, Turn, Waiter,
    };
    use crate::remote::Reply;
    use oleaph_shard::ShardId;

    fn waits(joined: Joined) -> futures_channel::oneshot::Receiver<Turn> {
        match joined {
            Joined::First(told, _) | Joined::Wait(told) => told,
            Joined::Lead(..) => panic!("waits: {joined:?}"),
        }
    }

    /// When the writes here join and take off.
    const START: Deadline = Deadline::ZERO;

    /// The committee of the shards here.
    static COMMITTEE: BTreeSet<NodeId> = BTreeSet::new();

    /// A batch under `lead` that takes off at 0, with up to `most` of the
    /// writes waiting.
    fn fly<'batching>(
        batching: &'batching Batching,
        lead: &Lead,
        most: usize,
    ) -> (Flight<'batching>, Vec<Waiter>) {
        let bound = (&COMMITTEE, START);
        batching.lead(lead, bound, |others| others.count().min(most))
    }

    /// Has a batch for `shard` land that took `nanos`.
    fn land(batching: &Batching, shard: ShardId, nanos: u64) {
        let lead = leads(batching.join(shard, b"a".to_vec(), START));
        let (flight, _with_it) = fly(batching, &lead, 0);
        drop(lead);
        flight.land(Deadline::from_nanos(nanos));
    }

    /// Batches for `shard`, whose writes gather much: they took 10 ms, and
    /// take longer lately.
    fn gathered(shard: ShardId) -> Batching {
        let batching = Batching::default();
        land(&batching, shard, 10_000);
        land(&batching, shard, 100_000);
        batching
    }

    fn leads(joined: Joined) -> Lead {
        let Joined::Lead(_mine, lead) = joined else {
            panic!("leads: {joined:?}");
        };
        lead
    }

    /// `count` batches for `shard` on their way.
    fn flying(batching: &Batching, shard: ShardId, count: usize) -> Vec<Flight<'_>> {
        let one = |_| {
            let lead = leads(batching.join(shard, b"a".to_vec(), START));
            fly(batching, &lead, 0).0
        };
        (0..count).map(one).collect()
    }

    /// The signing a waiting write was handed, with its own command.
    fn handed(turn: &mut futures_channel::oneshot::Receiver<Turn>) -> (Vec<u8>, Lead) {
        let Ok(Some(Turn::Lead(command, lead))) = turn.try_recv() else {
            panic!("handed: not its turn");
        };
        (command, lead)
    }

    #[test]
    fn writes_that_come_while_one_signs_go_together_after_it() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let Joined::Lead(command, first) = batching.join(shard, b"a".to_vec(), START) else {
            panic!("the first signs at once");
        };
        assert_eq!(command, b"a", "its own");
        let (_flying, alone) = fly(&batching, &first, 1);
        assert!(alone.is_empty(), "alone");
        let b = waits(batching.join(shard, b"b".to_vec(), START));
        let mut c = waits(batching.join(shard, b"c".to_vec(), START));
        let mut d = waits(batching.join(shard, b"d".to_vec(), START));
        // Another shard's writes do not wait for it.
        assert!(matches!(
            batching.join(ShardId::new(2), b"e".to_vec(), START),
            Joined::Lead(..)
        ));
        drop(first);
        let Some(Ok(Turn::Lead(own, lead))) = b.now_or_never() else {
            panic!("the first waiting signs next");
        };
        assert_eq!(own, b"b", "its own");
        let (_also, taken) = fly(&batching, &lead, 1);
        let commands: Vec<&[u8]> = taken.iter().map(Waiter::command).collect();
        assert_eq!(commands, [b"c"], "the rest, up to the most");
        assert!(c.try_recv().unwrap().is_none(), "c waits for its reply");
        for waiter in taken {
            waiter.tell(Some(Reply::NoReplica));
        }
        assert!(matches!(
            c.try_recv(),
            Ok(Some(Turn::Told(Some(Reply::NoReplica))))
        ));
        assert!(d.try_recv().unwrap().is_none(), "d waits to sign");
        drop(lead);
        let (_command, last) = handed(&mut d);
        drop(fly(&batching, &last, 1));
        drop(last);
        assert!(
            matches!(batching.join(shard, b"f".to_vec(), START), Joined::Lead(..)),
            "none signs, once none waits"
        );
    }

    #[test]
    fn writes_wait_while_some_batches_fly_and_go_together_once_one_lands() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let mut flights = flying(&batching, shard, SOME);
        let mut b = waits(batching.join(shard, b"b".to_vec(), START));
        let mut c = waits(batching.join(shard, b"c".to_vec(), START));
        assert!(b.try_recv().unwrap().is_none(), "b waits for a landing");
        drop(flights.pop());
        let (_command, lead) = handed(&mut b);
        let (_flight, taken) = fly(&batching, &lead, 1);
        let commands: Vec<&[u8]> = taken.iter().map(Waiter::command).collect();
        assert_eq!(commands, [b"c"], "with what queued");
        drop(lead);
        assert!(c.try_recv().unwrap().is_none(), "c is in b's batch");
        let mut d = waits(batching.join(shard, b"d".to_vec(), START));
        assert!(d.try_recv().unwrap().is_none(), "so many fly again");
        drop(flights);
        assert!(
            matches!(d.try_recv(), Ok(Some(Turn::Lead(..)))),
            "d signs once they landed"
        );
    }

    #[test]
    fn a_large_batch_goes_without_waiting_for_one_to_land() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let mut flights = flying(&batching, shard, SOME);
        // Enough writes, or as many bytes as a batch holds.
        let small = vec![vec![7]; ENOUGH];
        let long = vec![vec![7], vec![7; SignedBatch::ROOM]];
        for full in [small, long].into_iter().cycle().take(FLYING - SOME) {
            let mut turns: Vec<_> = full
                .into_iter()
                .map(|command| {
                    let queue = batching.shards.lock();
                    assert!(!queue[&shard].open(), "not large yet");
                    drop(queue);
                    waits(batching.join(shard, command, START))
                })
                .collect();
            let (_command, lead) = handed(&mut turns[0]);
            let (flight, _with_it) = fly(&batching, &lead, usize::MAX);
            flights.push(flight);
            drop(lead);
        }
        // So many are the most, full or not.
        let mut turns: Vec<_> = (0..ENOUGH)
            .map(|_| waits(batching.join(shard, b"b".to_vec(), START)))
            .collect();
        assert!(turns[0].try_recv().unwrap().is_none(), "none may fly");
        drop(flights.pop());
        let _next = handed(&mut turns[0]);
    }

    #[test]
    fn a_batch_that_lands_while_another_signs_leaves_the_queue_to_it() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec(), START));
        let (flight, _none) = fly(&batching, &first, 1);
        drop(first);
        let second = leads(batching.join(shard, b"b".to_vec(), START));
        // The first batch lands while the second signs: the queue holds
        // the writes that come meanwhile for it.
        drop(flight);
        let mut c = waits(batching.join(shard, b"c".to_vec(), START));
        assert!(c.try_recv().unwrap().is_none(), "c waits for b");
        let (_flight, taken) = fly(&batching, &second, 1);
        let commands: Vec<&[u8]> = taken.iter().map(Waiter::command).collect();
        assert_eq!(commands, [b"c"], "b signs c with it");
        drop(second);
    }

    #[test]
    fn gathered_much_fewer_batches_fly_until_one_is_full() {
        let shard = ShardId::FIRST;
        let batching = gathered(shard);
        let flights = flying(&batching, shard, FEW);
        let mut turns: Vec<_> = (1..SignedBatch::MAX)
            .map(|_| waits(batching.join(shard, b"b".to_vec(), START)))
            .collect();
        assert!(turns[0].try_recv().unwrap().is_none(), "not full yet");
        turns.push(waits(batching.join(shard, b"b".to_vec(), START)));
        let _next = handed(&mut turns[0]);
        drop(flights);
    }

    #[test]
    fn gathered_much_writes_that_waited_long_go_while_some_fly() {
        let shard = ShardId::FIRST;
        let batching = gathered(shard);
        let mut flights = flying(&batching, shard, FEW);
        for _ in FEW..=SOME {
            let Joined::First(mut told, taken) = batching.join(shard, b"b".to_vec(), START) else {
                panic!("the first to wait");
            };
            let Joined::Wait(_second) = batching.join(shard, b"c".to_vec(), START) else {
                panic!("the second to wait");
            };
            assert!(told.try_recv().unwrap().is_none(), "waits at first");
            batching.waited(shard, taken);
            if flights.len() < SOME {
                let (_command, lead) = handed(&mut told);
                let (flight, with_it) = fly(&batching, &lead, usize::MAX);
                assert_eq!(with_it.len(), 1, "the second goes with it");
                flights.push(flight);
                drop(lead);
                // Those that waited are gone: the next wait anew.
                batching.waited(shard, taken);
            } else {
                assert!(told.try_recv().unwrap().is_none(), "so many fly");
            }
        }
        assert_eq!(flights.len(), SOME, "and no more");
    }

    #[test]
    fn the_writes_a_batch_has_no_room_for_go_as_soon_as_they_may() {
        let shard = ShardId::FIRST;
        let batching = gathered(shard);
        let _flights = flying(&batching, shard, FEW - 1);
        let first = leads(batching.join(shard, b"a".to_vec(), START));
        let _gone = waits(batching.join(shard, b"b".to_vec(), START));
        let mut left = waits(batching.join(shard, b"c".to_vec(), START));
        let (_flight, _with_it) = fly(&batching, &first, 1);
        drop(first);
        let _next = handed(&mut left);
    }

    #[test]
    fn how_long_batches_took_is_of_one_committee() {
        let shard = ShardId::FIRST;
        let batching = gathered(shard);
        let gather = || batching.shards.lock()[&shard].pace.gather();
        let before = flying(&batching, shard, 1).pop().unwrap();
        assert_eq!(gather(), Gather::Much, "of the first");
        let others = BTreeSet::from([NodeId::new(9)]);
        let lead = leads(batching.join(shard, b"a".to_vec(), START));
        let (flight, _none) = batching.lead(&lead, (&others, START), |_| 0);
        drop(lead);
        assert_eq!(gather(), Gather::Little, "none of the next landed");
        // Were the first's batch the next's least, its own would be slow.
        before.land(Deadline::from_nanos(1));
        flight.land(Deadline::from_nanos(100));
        assert_eq!(gather(), Gather::Little, "one of the first says nothing");
        land(&batching, shard, 1_000);
        assert_eq!(gather(), Gather::Little, "the first starts anew");
        land(&batching, shard, 10_000);
        assert_eq!(gather(), Gather::Much, "and comes to take longer");
    }

    #[test]
    fn a_batch_given_up_tells_nothing_of_how_long_they_take() {
        let shard = ShardId::FIRST;
        let batching = Batching::default();
        drop(flying(&batching, shard, 2));
        let queues = batching.shards.lock();
        assert_eq!(queues[&shard].flying, 0, "none on its way");
        let mut never = Pace::default();
        never.toward(&COMMITTEE);
        assert_eq!(queues[&shard].pace, never, "as if none had gone");
        drop(queues);
    }

    #[test]
    fn a_batch_says_how_long_its_writes_waited_and_took() {
        let shard = ShardId::FIRST;
        let batching = Batching::default();
        let at = Deadline::from_nanos;
        let Joined::Lead(_mine, lead) = batching.join(shard, b"a".to_vec(), at(10)) else {
            panic!("none signs");
        };
        let _second = batching.join(shard, b"b".to_vec(), at(30));
        let (flight, with_it) = batching.lead(&lead, (&COMMITTEE, at(100)), |_| 1);
        assert_eq!(with_it.len(), 1, "both");
        assert_eq!(
            flight.waited,
            Settled::once(90).and(Settled::once(70)),
            "from when each came"
        );
        // One that led in turn waited from when it came, too.
        let third = batching.join(shard, b"c".to_vec(), at(50));
        drop(lead);
        let (_command, next) = handed(&mut waits(third));
        let (alone, _none) = batching.lead(&next, (&COMMITTEE, at(100)), |_| 0);
        assert_eq!(alone.waited, Settled::once(50), "in turn");
    }

    #[test]
    fn a_write_given_up_before_it_signs_hands_the_signing_on() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec(), START));
        let mut next = waits(batching.join(shard, b"b".to_vec(), START));
        // Given up while it lets the others join, before it took any.
        drop(first);
        let (_command, second) = handed(&mut next);
        drop(second);
        assert!(
            batching.shards.lock()[&shard].waiting.is_empty(),
            "none waits"
        );
        assert!(
            matches!(batching.join(shard, b"c".to_vec(), START), Joined::Lead(..)),
            "the next write signs at once"
        );
    }

    #[test]
    fn a_write_given_up_hands_its_turn_on() {
        // Handing on a turn nobody hears happens under the queue's lock:
        // the turn must not take the lock again as it is let go, so the
        // test gives up on a thread that waits on itself.
        let (done, finished) = std::sync::mpsc::channel();
        let _alone = std::thread::spawn(move || {
            let batching = Batching::default();
            let shard = ShardId::FIRST;
            let first = leads(batching.join(shard, b"a".to_vec(), START));
            let gone = waits(batching.join(shard, b"b".to_vec(), START));
            let mut next = waits(batching.join(shard, b"c".to_vec(), START));
            drop(gone);
            drop(fly(&batching, &first, 0));
            drop(first);
            let _sent = done.send(next.try_recv());
        });
        let turn = finished.recv_timeout(std::time::Duration::from_secs(10));
        assert!(
            matches!(turn, Ok(Ok(Some(Turn::Lead(..))))),
            "skips it: {turn:?}"
        );
    }

    #[test]
    fn a_turn_handed_to_a_write_given_up_unheard_goes_on() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec(), START));
        let unheard = waits(batching.join(shard, b"b".to_vec(), START));
        let mut next = waits(batching.join(shard, b"c".to_vec(), START));
        drop(first);
        // `b` was handed the signing, and is given up before it heard so.
        drop(unheard);
        assert!(
            matches!(next.try_recv(), Ok(Some(Turn::Lead(..)))),
            "c signs instead"
        );
    }
}
