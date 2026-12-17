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

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::task::Poll;

use std::collections::BTreeSet;

use futures_channel::oneshot;
use futures_util::future::Either;
use oleaph_bft::SignedBatch;
use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId};
use parking_lot::Mutex;

use super::{Client, Time};
use crate::remote::{Call, Reach, Reply};

use crate::signed::{STATUS_PAUSE, STATUS_POLLS, Signer, WATCH, settled};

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
    waiting: VecDeque<Waiter>,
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
        if queue.signing == Signing::Idle {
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
    /// writes that wait: it hands the signing on when the guard drops.
    pub(crate) fn lead(&self, shard: ShardId, most: usize) -> (Lead<'_>, Vec<Waiter>) {
        let taken = self
            .shards
            .lock()
            .get_mut(&shard)
            .map_or_else(Vec::new, |queue| {
                let count = queue.waiting.len().min(most);
                queue.waiting.drain(..count).collect()
            });
        (
            Lead {
                batching: self,
                shard,
            },
            taken,
        )
    }

    /// Hands the signing for `shard` on: to the first write waiting, if
    /// any; else none signs for it.
    fn hand_on(&self, shard: ShardId) {
        let mut shards = self.shards.lock();
        let Some(queue) = shards.get_mut(&shard) else {
            return;
        };
        while let Some(Waiter { command, turn }) = queue.waiting.pop_front() {
            // A write no longer waiting cannot sign: the next one does.
            if turn.send(Turn::Lead(command)).is_ok() {
                return;
            }
        }
        let _idle = shards.remove(&shard);
    }
}

/// Writes `command`, the bytes of a command, to the shard `target`
/// that `committee` keeps, signed by `signer` with the writes to it
/// that wait meanwhile, as the module docs tell.
pub(super) async fn batched<R: Reach, T: Time>(
    client: &Client<R, T>,
    committee: &BTreeSet<NodeId>,
    target: &Shard,
    signer: &Signer,
    command: Vec<u8>,
) -> Option<Reply> {
    let shard = target.id();
    let mine = match client.batching.join(shard, command) {
        Joined::Lead(mine) => mine,
        Joined::Wait(turn) => match turn.await.ok()? {
            Turn::Lead(mine) => mine,
            Turn::Told(reply) => return reply,
        },
    };
    // The writes ready at the same moment join it first.
    yielded().await;
    let (lead, others) = client.batching.lead(shard, SignedBatch::MAX - 1);
    let commands = std::iter::once(mine)
        .chain(others.iter().map(|other| other.command().to_vec()))
        .collect();
    let calls = signer.sign_batch(target, commands, client.time.now());
    // Signed: the writes that came meanwhile sign theirs.
    drop(lead);
    let Some((submit, asks)) = calls else {
        for other in others {
            other.tell(None);
        }
        return None;
    };
    let mut replies = settle_each(client, committee, shard, submit, asks)
        .await
        .into_iter();
    let reply = replies.next().flatten();
    for (other, told) in others.into_iter().zip(replies) {
        other.tell(told);
    }
    reply
}

/// Hands `submit`, one or a batch of signed ingresses, to the shard
/// `shard` that `committee` keeps, then asks with each of `asks` what
/// became of its ingress until one member proves, or enough agree, it
/// settled: the reply each stands for, in order, `None` where that is
/// unknown.
pub(super) async fn settle_each<R: Reach, T: Time>(
    client: &Client<R, T>,
    committee: &BTreeSet<NodeId>,
    shard: ShardId,
    submit: Call,
    asks: Vec<Call>,
) -> Vec<Option<Reply>> {
    // Members that take longer to settle an ingress than the client
    // waits still hand it on: the client watches for what became of it,
    // as enough members agree once a height they apply settles it, until
    // it settled, or until it expired on every member's clock. A watch
    // that ends unsettled sooner than a pause is not asked again before
    // the pause is over.
    let mut told = match client.agree(committee, submit, shard).await {
        Some(Reply::Statuses(statuses)) if statuses.len() == asks.len() => {
            statuses.into_iter().map(settled).collect()
        }
        Some(Reply::Status(status)) => vec![settled(status); asks.len()],
        Some(Reply::Statuses(_)) | None => vec![None; asks.len()],
        Some(other) => vec![Some(other); asks.len()],
    };
    for _ in 0..STATUS_POLLS {
        if told.iter().all(Option::is_some) {
            break;
        }
        let unsettled = told.iter().zip(&asks).enumerate();
        let watched = unsettled.filter(|(_, (answer, _))| answer.is_none()).map(
            |(slot, (_, ask))| async move {
                let reply = match client.agree(committee, watch(ask), shard).await {
                    Some(Reply::Status(status)) => settled(status),
                    other => other,
                };
                (slot, reply)
            },
        );
        let watched = std::pin::pin!(futures_util::future::join_all(watched));
        let paused = std::pin::pin!(client.time.pause(STATUS_PAUSE));
        let unpaused = match futures_util::future::select(watched, paused).await {
            Either::Left((replies, rest)) => {
                tell(&mut told, replies);
                Some(rest)
            }
            Either::Right(((), watched)) => {
                tell(&mut told, watched.await);
                None
            }
        };
        if let Some(rest) = unpaused.filter(|_| told.iter().any(Option::is_none)) {
            rest.await;
        }
    }
    told
}

/// Puts each of `replies` in the slot of `told` it answers.
fn tell(told: &mut [Option<Reply>], replies: Vec<(usize, Option<Reply>)>) {
    for (slot, reply) in replies {
        if let Some(told) = told.get_mut(slot) {
            *told = reply;
        }
    }
}

/// The call that waits for what `ask`, a [`Call::Status`], asks of.
fn watch(ask: &Call) -> Call {
    if let Call::Status { ingress, expiry } = *ask {
        Call::Watch {
            ingress,
            expiry,
            within: WATCH,
        }
    } else {
        ask.clone()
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
        self.batching.hand_on(self.shard);
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::{Batching, Joined, Turn};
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
        let (first, alone) = batching.lead(shard, 1);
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
        let (lead, taken) = batching.lead(shard, 1);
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
