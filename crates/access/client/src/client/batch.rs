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
//! At most [`FLYING`] batches for a shard are on their way at once. The
//! writes that come while that many are queue, and the one that lands
//! lets the next batch sign all that queued, up to its most: under a load
//! the committee does not keep up with, batches grow rather than
//! multiply, and each write costs the gateway and the members less, not
//! more, the more of them wait.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::task::Poll;

use futures_channel::oneshot;
use oleaph_shard::ShardId;
use parking_lot::Mutex;

use crate::remote::Reply;

/// How many batches for one shard are on their way at once, at most.
pub(crate) const FLYING: usize = 64;

/// The writes waiting to be signed, for each shard a client writes to.
#[derive(Debug, Default)]
pub(crate) struct Batching {
    shards: Mutex<BTreeMap<ShardId, Queue>>,
}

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
    /// [`FLYING`] are on their way.
    fn open(&self) -> bool {
        self.signing == Signing::Idle && self.flying < FLYING
    }

    /// Whether nothing is left of the queue.
    fn spent(&self) -> bool {
        self.signing == Signing::Idle && self.flying == 0 && self.waiting.is_empty()
    }

    /// Hands the signing to the first write still waiting, if a batch may
    /// sign now.
    fn hand_on(&mut self) {
        if !self.open() {
            return;
        }
        while let Some(Waiter { command, turn }) = self.waiting.pop_front() {
            // A write no longer waiting cannot sign: the next one does.
            if turn.send(Turn::Lead(command)).is_ok() {
                self.signing = Signing::Busy;
                return;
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
    /// To sign the writes waiting with its own, as it carries back.
    Lead(Vec<u8>),
    /// What became of it, once another signed it: `None` when that is
    /// unknown.
    Told(Option<Reply>),
}

/// How a write joins its shard's queue.
#[derive(Debug)]
pub(crate) enum Joined {
    /// None signs for the shard: it signs, its own command first.
    Lead(Vec<u8>),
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
            return Joined::Lead(command);
        }
        let (turn, told) = oneshot::channel();
        queue.waiting.push_back(Waiter { command, turn });
        drop(shards);
        Joined::Wait(told)
    }

    /// The signing for `shard` that a write took on, with up to `most`
    /// writes that wait, and the batch's flight: the signing goes on when
    /// [`Lead`] drops, and the batch lands when [`Flight`] does.
    pub(crate) fn lead(&self, shard: ShardId, most: usize) -> (Lead<'_>, Flight<'_>, Vec<Waiter>) {
        let taken = self
            .shards
            .lock()
            .get_mut(&shard)
            .map_or_else(Vec::new, |queue| {
                queue.flying = queue.flying.saturating_add(1);
                let count = queue.waiting.len().min(most);
                queue.waiting.drain(..count).collect()
            });
        (
            Lead {
                batching: self,
                shard,
            },
            Flight {
                batching: self,
                shard,
            },
            taken,
        )
    }

    /// Ends the signing for `shard`, or the flight of one of its batches,
    /// as `ended` does, and hands the signing on to the first write
    /// waiting if a batch may sign now.
    fn end(&self, shard: ShardId, ended: impl FnOnce(&mut Queue)) {
        let mut shards = self.shards.lock();
        let Some(queue) = shards.get_mut(&shard) else {
            return;
        };
        ended(queue);
        queue.hand_on();
        if queue.spent() {
            let _idle = shards.remove(&shard);
        }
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
/// given up.
#[derive(Debug)]
pub(crate) struct Lead<'batching> {
    batching: &'batching Batching,
    shard: ShardId,
}

impl Drop for Lead<'_> {
    fn drop(&mut self) {
        self.batching
            .end(self.shard, |queue| queue.signing = Signing::Idle);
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
        self.batching.end(self.shard, |queue| {
            queue.flying = queue.flying.saturating_sub(1);
        });
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::{Batching, FLYING, Joined, Turn};
    use crate::remote::Reply;
    use oleaph_shard::ShardId;

    fn waits(joined: Joined) -> futures_channel::oneshot::Receiver<Turn> {
        let Joined::Wait(told) = joined else {
            panic!("waits: {joined:?}");
        };
        told
    }

    #[test]
    fn writes_that_come_while_one_signs_go_together_after_it() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        assert!(
            matches!(batching.join(shard, b"a".to_vec()), Joined::Lead(command) if command == b"a"),
            "the first signs at once"
        );
        let (first, _flying, alone) = batching.lead(shard, 1);
        assert!(alone.is_empty(), "alone");
        let b = waits(batching.join(shard, b"b".to_vec()));
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        let mut d = waits(batching.join(shard, b"d".to_vec()));
        // Another shard's writes do not wait for it.
        assert!(matches!(
            batching.join(ShardId::new(2), b"e".to_vec()),
            Joined::Lead(_)
        ));
        drop(first);
        let Some(Ok(Turn::Lead(command))) = b.now_or_never() else {
            panic!("the first waiting signs next");
        };
        assert_eq!(command, b"b", "its own");
        let (lead, _also, taken) = batching.lead(shard, 1);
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
        assert!(
            matches!(d.try_recv(), Ok(Some(Turn::Lead(_)))),
            "then signs"
        );
        drop(batching.lead(shard, 1));
        assert!(
            matches!(batching.join(shard, b"f".to_vec()), Joined::Lead(_)),
            "none signs, once none waits"
        );
    }

    #[test]
    fn writes_wait_while_so_many_batches_fly_and_go_together_once_one_lands() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let mut flights = Vec::new();
        for _ in 0..FLYING {
            assert!(matches!(
                batching.join(shard, b"a".to_vec()),
                Joined::Lead(_)
            ));
            let (lead, flight, _none) = batching.lead(shard, 1);
            drop(lead);
            flights.push(flight);
        }
        let mut b = waits(batching.join(shard, b"b".to_vec()));
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        assert!(b.try_recv().unwrap().is_none(), "b waits for a landing");
        drop(flights.pop());
        assert!(
            matches!(b.try_recv(), Ok(Some(Turn::Lead(_)))),
            "one landed: b signs"
        );
        let (lead, _flight, taken) = batching.lead(shard, 1);
        let commands: Vec<&[u8]> = taken.iter().map(super::Waiter::command).collect();
        assert_eq!(commands, [b"c"], "with what queued");
        drop(lead);
        assert!(c.try_recv().unwrap().is_none(), "c is in b's batch");
        let mut d = waits(batching.join(shard, b"d".to_vec()));
        assert!(d.try_recv().unwrap().is_none(), "so many fly again");
        drop(flights);
        assert!(
            matches!(d.try_recv(), Ok(Some(Turn::Lead(_)))),
            "d signs once they landed"
        );
    }

    #[test]
    fn a_batch_that_lands_while_another_signs_leaves_the_queue_to_it() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let _first = batching.join(shard, b"a".to_vec());
        let (lead, flight, _none) = batching.lead(shard, 1);
        drop(lead);
        assert!(matches!(
            batching.join(shard, b"b".to_vec()),
            Joined::Lead(_)
        ));
        // The first batch lands while the second signs: the queue holds
        // the writes that come meanwhile for it.
        drop(flight);
        let mut c = waits(batching.join(shard, b"c".to_vec()));
        assert!(c.try_recv().unwrap().is_none(), "c waits for b");
        let (second, _flight, taken) = batching.lead(shard, 1);
        let commands: Vec<&[u8]> = taken.iter().map(super::Waiter::command).collect();
        assert_eq!(commands, [b"c"], "b signs c with it");
        drop(second);
    }

    #[test]
    fn a_shard_with_nothing_left_to_sign_or_land_is_forgotten() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let _first = batching.join(shard, b"a".to_vec());
        let (lead, flight, _none) = batching.lead(shard, 1);
        drop(lead);
        assert!(!batching.shards.lock().is_empty(), "a batch flies");
        drop(flight);
        assert!(batching.shards.lock().is_empty(), "all landed");
    }

    #[test]
    fn a_write_given_up_hands_its_turn_on() {
        let batching = Batching::default();
        let shard = ShardId::FIRST;
        let _first = batching.join(shard, b"a".to_vec());
        let gone = waits(batching.join(shard, b"b".to_vec()));
        let mut next = waits(batching.join(shard, b"c".to_vec()));
        drop(gone);
        drop(batching.lead(shard, 0));
        assert!(
            matches!(next.try_recv(), Ok(Some(Turn::Lead(_)))),
            "skips it"
        );
    }
}
