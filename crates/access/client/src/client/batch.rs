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
//! While [`FEW`] batches for a shard are on their way, the next waits
//! until it is full or one of them lands, as Nagle's algorithm (RFC 896)
//! has a short packet wait for an acknowledgement. A signature takes as
//! many bytes as dozens of small writes, on the wire and on each member's
//! disk, and does not compress. A write waits for about as long as the
//! batches on their way land apart, a small part of what it takes to
//! settle.
//!
//! At most [`FLYING`] batches, full ones too, are on their way at once:
//! under a load the committee does not keep up with, the writes queue
//! here rather than multiply the batches there.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::task::Poll;

use futures_channel::oneshot;
use oleaph_bft::SignedBatch;
use oleaph_shard::ShardId;
use parking_lot::Mutex;

use crate::remote::Reply;

/// How many batches for one shard are on their way before the next waits
/// to be full.
const FEW: usize = 16;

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
}

impl Queue {
    /// Whether a write may sign a batch now: none signs, and fewer than
    /// [`FEW`] are on their way, or fewer than [`FLYING`] and the batch
    /// is full.
    fn open(&self) -> bool {
        self.signing == Signing::Idle
            && (self.flying < FEW || (self.flying < FLYING && self.full()))
    }

    /// Whether the writes waiting fill a batch: not even an empty one
    /// would go with them.
    fn full(&self) -> bool {
        let lengths = self.waiting.iter().map(|each| each.command.len());
        SignedBatch::share(lengths.chain([0])) <= self.waiting.len()
    }

    /// Whether nothing is left of the queue.
    fn spent(&self) -> bool {
        self.signing == Signing::Idle && self.flying == 0 && self.waiting.is_empty()
    }

    /// Hands the signing to the first write still waiting, if a batch may
    /// sign now: the [`Lead`] it gets gives the signing back however the
    /// write ends, even unheard. `shards` holds this queue, as `shard`'s,
    /// and is locked meanwhile.
    fn hand_on(&mut self, shards: &Shards, shard: ShardId) {
        if !self.open() {
            return;
        }
        while let Some(Waiter { command, turn }) = self.waiting.pop_front() {
            let lead = Lead {
                shards: Some(Arc::clone(shards)),
                shard,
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
    /// Another signs: it waits for its turn.
    Wait(oneshot::Receiver<Turn>),
}

impl Batching {
    /// Joins `command`, a write to `shard`, to the shard's queue.
    pub(crate) fn join(&self, shard: ShardId, command: Vec<u8>) -> Joined {
        let mut shards = self.shards.lock();
        let queue = shards.entry(shard).or_default();
        if queue.open() {
            queue.signing = Signing::Busy;
            drop(shards);
            let lead = Lead {
                shards: Some(Arc::clone(&self.shards)),
                shard,
            };
            return Joined::Lead(command, lead);
        }
        let (turn, told) = oneshot::channel();
        queue.waiting.push_back(Waiter { command, turn });
        // It may be the one that fills the batch.
        queue.hand_on(&self.shards, shard);
        drop(shards);
        Joined::Wait(told)
    }

    /// The first writes that wait for the signing of `shard` that a write
    /// holds as `lead`, as many as `fitting` says of their commands' lengths,
    /// and the batch's flight: the signing goes on when `lead` drops, and
    /// the batch lands when [`Flight`] does.
    pub(crate) fn lead(
        &self,
        lead: &Lead,
        fitting: impl FnOnce(&mut dyn Iterator<Item = usize>) -> usize,
    ) -> (Flight<'_>, Vec<Waiter>) {
        let shard = lead.shard;
        let taken = self
            .shards
            .lock()
            .get_mut(&shard)
            .map_or_else(Vec::new, |queue| {
                queue.flying = queue.flying.saturating_add(1);
                let mut lengths = queue.waiting.iter().map(|each| each.command.len());
                let count = fitting(&mut lengths).min(queue.waiting.len());
                queue.waiting.drain(..count).collect()
            });
        (
            Flight {
                batching: self,
                shard,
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
    let Some(queue) = locked.get_mut(&shard) else {
        return;
    };
    ended(queue);
    queue.hand_on(shards, shard);
    if queue.spent() {
        let _idle = locked.remove(&shard);
    }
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
    use futures_util::FutureExt as _;

    use super::{Batching, FEW, FLYING, Flight, Joined, Lead, SignedBatch, Turn};
    use crate::remote::Reply;
    use oleaph_shard::ShardId;

    fn waits(joined: Joined) -> futures_channel::oneshot::Receiver<Turn> {
        let Joined::Wait(told) = joined else {
            panic!("waits: {joined:?}");
        };
        told
    }

    fn leads(joined: Joined) -> Lead {
        let Joined::Lead(_mine, lead) = joined else {
            panic!("leads: {joined:?}");
        };
        lead
    }

    /// As many batches for `shard` as fly before the next waits.
    fn few(batching: &Batching, shard: ShardId) -> Vec<Flight<'_>> {
        let fly = |_| {
            let lead = leads(batching.join(shard, b"a".to_vec()));
            batching.lead(&lead, |_| 0).0
        };
        (0..FEW).map(fly).collect()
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
        let Joined::Lead(command, first) = batching.join(shard, b"a".to_vec()) else {
            panic!("the first signs at once");
        };
        assert_eq!(command, b"a", "its own");
        let (_flying, alone) = batching.lead(&first, |_| 1);
        assert!(alone.is_empty(), "alone");
        let b = waits(batching.join(shard, b"b".to_vec()));
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        let mut d = waits(batching.join(shard, b"d".to_vec()));
        // Another shard's writes do not wait for it.
        assert!(matches!(
            batching.join(ShardId::new(2), b"e".to_vec()),
            Joined::Lead(..)
        ));
        drop(first);
        let Some(Ok(Turn::Lead(own, lead))) = b.now_or_never() else {
            panic!("the first waiting signs next");
        };
        assert_eq!(own, b"b", "its own");
        let (_also, taken) = batching.lead(&lead, |_| 1);
        let commands: Vec<&[u8]> = taken.iter().map(super::Waiter::command).collect();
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
        drop(batching.lead(&last, |_| 1));
        drop(last);
        assert!(
            matches!(batching.join(shard, b"f".to_vec()), Joined::Lead(..)),
            "none signs, once none waits"
        );
    }

    #[test]
    fn writes_wait_while_a_few_batches_fly_and_go_together_once_one_lands() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let mut flights = few(&batching, shard);
        let mut b = waits(batching.join(shard, b"b".to_vec()));
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        assert!(b.try_recv().unwrap().is_none(), "b waits for a landing");
        drop(flights.pop());
        let (_command, lead) = handed(&mut b);
        let (_flight, taken) = batching.lead(&lead, |_| 1);
        let commands: Vec<&[u8]> = taken.iter().map(super::Waiter::command).collect();
        assert_eq!(commands, [b"c"], "with what queued");
        drop(lead);
        assert!(c.try_recv().unwrap().is_none(), "c is in b's batch");
        let mut d = waits(batching.join(shard, b"d".to_vec()));
        assert!(d.try_recv().unwrap().is_none(), "so many fly again");
        drop(flights);
        assert!(
            matches!(d.try_recv(), Ok(Some(Turn::Lead(..)))),
            "d signs once they landed"
        );
    }

    #[test]
    fn a_full_batch_goes_without_waiting_for_one_to_land() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let mut flights = few(&batching, shard);
        // As many writes as a batch holds, or as many bytes.
        let small = vec![vec![7]; SignedBatch::MAX];
        let long = vec![vec![7; SignedBatch::ROOM / 2 + 1]; 2];
        for full in [small, long].into_iter().cycle().take(FLYING - FEW) {
            let mut turns: Vec<_> = full
                .into_iter()
                .map(|command| {
                    let queue = batching.shards.lock();
                    assert!(!queue[&shard].open(), "not full yet");
                    drop(queue);
                    waits(batching.join(shard, command))
                })
                .collect();
            let (_command, lead) = handed(&mut turns[0]);
            let (flight, _with_it) = batching.lead(&lead, |others| others.count());
            flights.push(flight);
            drop(lead);
        }
        // So many are the most, full or not.
        let mut turns: Vec<_> = (0..SignedBatch::MAX)
            .map(|_| waits(batching.join(shard, b"b".to_vec())))
            .collect();
        assert!(turns[0].try_recv().unwrap().is_none(), "none may fly");
        drop(flights.pop());
        let _next = handed(&mut turns[0]);
    }

    #[test]
    fn a_batch_that_lands_while_another_signs_leaves_the_queue_to_it() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec()));
        let (flight, _none) = batching.lead(&first, |_| 1);
        drop(first);
        let second = leads(batching.join(shard, b"b".to_vec()));
        // The first batch lands while the second signs: the queue holds
        // the writes that come meanwhile for it.
        drop(flight);
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        assert!(c.try_recv().unwrap().is_none(), "c waits for b");
        let (_flight, taken) = batching.lead(&second, |_| 1);
        let commands: Vec<&[u8]> = taken.iter().map(super::Waiter::command).collect();
        assert_eq!(commands, [b"c"], "b signs c with it");
        drop(second);
    }

    #[test]
    fn a_shard_with_nothing_left_to_sign_or_land_is_forgotten() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec()));
        let (flight, _none) = batching.lead(&first, |_| 1);
        drop(first);
        assert!(!batching.shards.lock().is_empty(), "a batch flies");
        drop(flight);
        assert!(batching.shards.lock().is_empty(), "all landed");
    }

    #[test]
    fn a_write_given_up_before_it_signs_hands_the_signing_on() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let first = leads(batching.join(shard, b"a".to_vec()));
        let mut next = waits(batching.join(shard, b"b".to_vec()));
        // Given up while it lets the others join, before it took any.
        drop(first);
        let (_command, second) = handed(&mut next);
        drop(second);
        assert!(batching.shards.lock().is_empty(), "nothing holds the shard");
        assert!(
            matches!(batching.join(shard, b"c".to_vec()), Joined::Lead(..)),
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
            let first = leads(batching.join(shard, b"a".to_vec()));
            let gone = waits(batching.join(shard, b"b".to_vec()));
            let mut next = waits(batching.join(shard, b"c".to_vec()));
            drop(gone);
            drop(batching.lead(&first, |_| 0));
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
        let first = leads(batching.join(shard, b"a".to_vec()));
        let unheard = waits(batching.join(shard, b"b".to_vec()));
        let mut next = waits(batching.join(shard, b"c".to_vec()));
        drop(first);
        // `b` was handed the signing, and is given up before it heard so.
        drop(unheard);
        assert!(
            matches!(next.try_recv(), Ok(Some(Turn::Lead(..)))),
            "c signs instead"
        );
    }
}
